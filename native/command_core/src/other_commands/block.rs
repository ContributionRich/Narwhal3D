// SPDX-License-Identifier: GPL-3.0-or-later

//! Offline Block command-state and planning session (#986).
//!
//! Built on the shared document block table (`narwhal_document_core::blocks`) for
//! definitions, instances, `BlockDefinitionId` / `ObjectId` identities,
//! `AffineTransform4x4` transforms, case-folded name normalization/uniqueness,
//! and bounded nested-definition cycle & depth checks.
//!
//! Models the interactive `Block` workflow:
//! 1. Select objects (preselection accepted; empty selection cancels cleanly).
//! 2. Pick a finite base point (NaN/Inf rejected without advancing session).
//! 3. Enter a definition name (defaulting to the next free name `Block 01`, `Block 02`, ...),
//!    with optional `Description`, `Url`, and `UrlDescription` metadata.
//!    Empty or whitespace-only names are refused and re-prompted.
//! 4. On name collision with an existing definition, explicitly prompt
//!    `Redefine | Rename | Cancel`. `Redefine` runs only on explicit choice and
//!    refuses direct or transitive self-nesting cycles and depth overflows cleanly.
//! 5. Emits an immutable [`v1::PlanV1`] consuming the selected objects, shifting
//!    definition members by `T(-base_point)`, and placing one instance with
//!    `T(+base_point)` under a single Undo record (`ExistingSingleRecordOnApply`).
//! 6. Cancelling at any prompt closes the session cleanly with no plan and no Undo record.
//!
//! This module is an offline Rust V1 library contract under `other_commands::block::v1`.
//! Catalog/menubar/toolbar registration is deferred to preserve host parity until
//! separately qualified host integration.

/// Version 1 offline Rust contract for the `Block` command.
pub mod v1 {
    use std::collections::BTreeSet;

    pub use narwhal_document_core::blocks::{
        fold_definition_name, normalize_definition_name, AffineTransform4x4, BlockDefinition,
        BlockDefinitionId, BlockError, BlockInstance, BlockLinkMode, BlockMember, BlockMemberKind,
        BlockTable, LayerId, MemberGeometryKind, NonInstanceObject, ObjectId, ObjectState,
        MAX_BLOCK_DESCRIPTION_BYTES, MAX_BLOCK_MEMBERS, MAX_BLOCK_NAME_BYTES, MAX_NESTING_DEPTH,
        NIL_ID,
    };

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across operand and plan lists.
    pub const MAX_RECORDS: usize = MAX_BLOCK_MEMBERS;
    /// OURS: maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = MAX_BLOCK_MEMBERS;
    /// Nil document UUID sentinel.
    const NIL_DOCUMENT_ID: [u8; 16] = [0u8; 16];

    /// Three-dimensional point or vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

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
        pub owner_id: ObjectId,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Stable operand reference preserving object identity and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectId,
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

    /// Session-local correlation header for one event.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Typed error alternatives for the Block family.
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
        EmptyDefinitionName,
        NameCollision,
        CyclicReference,
        NestingDepthExceeded,
    }

    /// Which typed field an error concerns.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        SessionId,
        RequestId,
        DocumentId,
        DocumentRevision,
        Operands,
        CPlane,
        BasePoint,
        DefinitionName,
        Description,
        Url,
        UrlDescription,
        CollisionChoice,
        BlockTable,
        Text,
        Option,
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
    }

    /// Operation admitted by this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum BlockOperationV1 {
        Block,
    }

    /// Optional definition metadata carried by a block definition.
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct BlockMetadataV1 {
        pub description: String,
        pub url: String,
        pub url_description: String,
    }

    /// Family-specific initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: BlockOperationV1,
        pub cplane: CPlaneFrameV1,
        pub block_table: BlockTable,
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

    /// Explicit user decision when a typed block name matches an existing definition.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum CollisionChoiceV1 {
        Redefine,
        Rename,
        Cancel,
    }

    /// Optional metadata options accepted while configuring the block definition.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum BlockOptionV1 {
        Description(String),
        Url(String),
        UrlDescription(String),
    }

    /// Family-specific interactive events for the Block session.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyEventV1 {
        SelectObjects(Vec<OperandRefV1>),
        BasePoint(Point3),
        DefinitionName(String),
        SetDescription(String),
        SetUrl(String),
        SetUrlDescription(String),
        CollisionChoice(CollisionChoiceV1),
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
        Option(BlockOptionV1),
        Family(FamilyEventV1),
    }

    /// Service placeholder for uniform V1 envelope shape (Block uses no external service).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {}

    /// Service request placeholder for uniform V1 envelope shape.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
    }

    /// Service reply placeholder for uniform V1 envelope shape.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
    }

    /// Value of one event fed to [`Session::feed`].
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

    /// Declared interactive session actions offered at a prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        ConfirmSelection,
        AcceptDefaultName,
        SetDescription,
        SetUrl,
        SetUrlDescription,
        Redefine,
        Rename,
        Cancel,
    }

    /// Prompt state emitted via [`StepOutcomeV1::AwaitInput`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectObjects,
        BasePoint,
        DefinitionName {
            default_name: String,
            metadata: BlockMetadataV1,
        },
        NameCollision {
            conflicting_name: String,
            existing_definition_id: BlockDefinitionId,
            choices: [CollisionChoiceV1; 3],
        },
    }

    impl FamilyPromptV1 {
        /// Human-readable command-bar prompt text.
        pub fn text(&self) -> String {
            match self {
                Self::SelectObjects => "Select objects to define block:".to_owned(),
                Self::BasePoint => "Block base point:".to_owned(),
                Self::DefinitionName { default_name, .. } => {
                    format!("Block definition name <{default_name}>:")
                }
                Self::NameCollision {
                    conflicting_name, ..
                } => format!(
                    "Block definition \"{conflicting_name}\" already exists (Redefine, Rename, Cancel):"
                ),
            }
        }
    }

    /// Block never emits a silent NoChange completion; cancel emits [`StepOutcomeV1::Cancelled`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// Typed outcome of one [`Session::begin`] or [`Session::feed`] step.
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

    /// One versioned step returned by [`Session::begin`] and [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// Document Undo history intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Planned block definition mutation kind.
    #[derive(Clone, Debug, PartialEq)]
    pub enum BlockActionV1 {
        CreateDefinition {
            name: String,
            base_point: Point3,
            metadata: BlockMetadataV1,
            members: Vec<BlockMember>,
        },
        RedefineDefinition {
            target_definition_id: BlockDefinitionId,
            name: String,
            base_point: Point3,
            metadata: BlockMetadataV1,
            members: Vec<BlockMember>,
        },
    }

    /// Operation-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        Block {
            action: BlockActionV1,
            instance_translation: Point3,
            instance_transform: AffineTransform4x4,
            member_relative_translation: Point3,
            member_transform: AffineTransform4x4,
        },
    }

    /// Immutable execution intent for `Block`. Carries no allocated production ID
    /// and never creates a separate Undo owner.
    #[derive(Clone, Debug, PartialEq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<ObjectId>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    impl PlanV1 {
        /// Structural, version, identity, bound, and transform invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    "Block: unsupported plan schema version",
                    false,
                ));
            }
            validate_identity(&self.correlation)?;
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "Block: plan must execute inside a single existing Undo record",
                    false,
                ));
            }
            if self.expected_operands.is_empty() || self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::EmptySelection,
                    corr,
                    FamilyFieldV1::Operands,
                    "Block: plan requires at least one selected operand to consume",
                    false,
                ));
            }
            for operand in &self.expected_operands {
                validate_operand_shape(operand, corr)?;
            }
            for &id in &self.consume_ids {
                if id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ConsumeIds,
                        "Block: consumed object identity is nil",
                        false,
                    ));
                }
            }
            let FamilyPlanV1::Block {
                action,
                instance_translation,
                instance_transform,
                member_relative_translation,
                member_transform,
            } = &self.family;

            let (name, base_point, metadata, members) = match action {
                BlockActionV1::CreateDefinition {
                    name,
                    base_point,
                    metadata,
                    members,
                } => (name, *base_point, metadata, members),
                BlockActionV1::RedefineDefinition {
                    target_definition_id,
                    name,
                    base_point,
                    metadata,
                    members,
                } => {
                    if *target_definition_id == NIL_ID {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Plan,
                            "Block: target definition identity is nil",
                            false,
                        ));
                    }
                    (name, *base_point, metadata, members)
                }
            };
            let op_records = operand_record_count(&self.expected_operands, corr)?;
            let total_plan_records = op_records
                .checked_add(self.consume_ids.len())
                .and_then(|n| n.checked_add(members.len()))
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Plan,
                        "Block: plan record count overflows",
                        false,
                    )
                })?;
            if total_plan_records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "Block: plan exceeds aggregate record limit",
                    false,
                ));
            }
            validate_definition_name_field(name, corr)?;
            validate_metadata(metadata, corr)?;
            let mut expected_ids = Vec::with_capacity(self.expected_operands.len());
            let mut seen_expected = BTreeSet::new();
            for op in &self.expected_operands {
                if !seen_expected.insert(op.object_id) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Operands,
                        "Block: expected_operands contains duplicate object id",
                        false,
                    ));
                }
                expected_ids.push(op.object_id);
            }
            let mut member_ids = Vec::with_capacity(members.len());
            for member in members {
                if member.id == NIL_ID || member.layer_id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Plan,
                        "Block: member contains a nil object or layer id",
                        false,
                    ));
                }
                match member.kind {
                    BlockMemberKind::Geometry { object_id, .. } => {
                        if object_id != member.id {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Plan,
                                "Block: geometry member object_id must match member id",
                                false,
                            ));
                        }
                    }
                    BlockMemberKind::NestedInstance {
                        instance_id,
                        definition_id,
                        transform,
                    } => {
                        if instance_id != member.id || definition_id == NIL_ID {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Plan,
                                "Block: nested instance member identity is invalid",
                                false,
                            ));
                        }
                        if transform.validate().is_err() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                corr,
                                FamilyFieldV1::Plan,
                                "Block: nested instance member transform is invalid",
                                false,
                            ));
                        }
                    }
                }
                member_ids.push(member.id);
            }
            if member_ids != self.consume_ids || self.consume_ids != expected_ids {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Plan,
                    "Block: expected_operands, consume_ids, and members must contain the same objects in order",
                    false,
                ));
            }
            validate_finite_point(
                base_point,
                corr,
                FamilyFieldV1::BasePoint,
                "Block: base point is not finite",
            )?;
            validate_finite_point(
                *instance_translation,
                corr,
                FamilyFieldV1::Plan,
                "Block: instance translation is not finite",
            )?;
            validate_finite_point(
                *member_relative_translation,
                corr,
                FamilyFieldV1::Plan,
                "Block: member translation is not finite",
            )?;
            if instance_transform.validate().is_err() || member_transform.validate().is_err() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    corr,
                    FamilyFieldV1::Plan,
                    "Block: transform matrix is not finite or not affine",
                    false,
                ));
            }
            let [bx, by, bz] = base_point;
            let expected_neg = [-bx, -by, -bz];
            let expected_instance_tf = AffineTransform4x4::translation(bx, by, bz)
                .map_err(|err| map_block_error(err, corr, FamilyFieldV1::Plan))?;
            let expected_member_tf = AffineTransform4x4::translation(-bx, -by, -bz)
                .map_err(|err| map_block_error(err, corr, FamilyFieldV1::Plan))?;
            if *instance_translation != base_point
                || *member_relative_translation != expected_neg
                || *instance_transform != expected_instance_tf
                || *member_transform != expected_member_tf
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Plan,
                    "Block: plan translations and 4x4 matrices must match base_point",
                    false,
                ));
            }
            Ok(())
        }

        /// Atomically applies this validated plan to `table`, consuming selected top-level
        /// objects, creating or redefining the [`BlockDefinition`], and placing one
        /// [`BlockInstance`] at `instance_transform`.
        pub fn apply_to_table(
            &self,
            table: &mut BlockTable,
            new_definition_id: Option<BlockDefinitionId>,
            new_instance_id: ObjectId,
            instance_layer_id: LayerId,
        ) -> Result<BlockDefinitionId, ErrorV1> {
            self.validate()?;
            let corr = Some(self.correlation);
            if new_instance_id == NIL_ID || instance_layer_id == NIL_ID {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Plan,
                    "Block: new instance and layer identifiers must be non-nil",
                    false,
                ));
            }

            let mut next = table.clone();
            for &id in &self.consume_ids {
                if next.instance(id).is_some() {
                    next.remove_instance(id)
                        .map_err(|err| map_block_error(err, corr, FamilyFieldV1::ConsumeIds))?;
                } else {
                    next.remove_non_instance(id)
                        .map_err(|err| map_block_error(err, corr, FamilyFieldV1::ConsumeIds))?;
                }
            }

            let FamilyPlanV1::Block {
                action,
                instance_transform,
                ..
            } = &self.family;

            let def_id = match action {
                BlockActionV1::CreateDefinition {
                    name,
                    base_point,
                    metadata,
                    members,
                } => {
                    let Some(id) = new_definition_id.filter(|id| *id != NIL_ID) else {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Plan,
                            "Block: CreateDefinition requires a non-nil definition id on apply",
                            false,
                        ));
                    };
                    next.add_definition(BlockDefinition {
                        id,
                        name: name.clone(),
                        description: metadata.description.clone(),
                        url: metadata.url.clone(),
                        url_description: metadata.url_description.clone(),
                        base_point: *base_point,
                        link_mode: BlockLinkMode::Embedded,
                        link_path: None,
                        members: members.clone(),
                    })
                    .map_err(|err| map_block_error(err, corr, FamilyFieldV1::Plan))?;
                    id
                }
                BlockActionV1::RedefineDefinition {
                    target_definition_id,
                    base_point,
                    metadata,
                    members,
                    ..
                } => {
                    if let Some(id) = new_definition_id {
                        if id != *target_definition_id {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Plan,
                                "Block: RedefineDefinition target id disagrees with apply id",
                                false,
                            ));
                        }
                    }
                    next.set_definition_members(*target_definition_id, members.clone())
                        .map_err(|err| map_block_error(err, corr, FamilyFieldV1::Plan))?;
                    next.update_definition_metadata(
                        *target_definition_id,
                        metadata.description.clone(),
                        metadata.url.clone(),
                        metadata.url_description.clone(),
                        *base_point,
                        BlockLinkMode::Embedded,
                        None,
                    )
                    .map_err(|err| map_block_error(err, corr, FamilyFieldV1::Plan))?;
                    *target_definition_id
                }
            };

            next.add_instance(BlockInstance {
                id: new_instance_id,
                definition_id: def_id,
                transform: *instance_transform,
                layer_id: instance_layer_id,
                state: ObjectState::Normal,
                group_ids: Vec::new(),
            })
            .map_err(|err| map_block_error(err, corr, FamilyFieldV1::Plan))?;

            *table = next;
            Ok(def_id)
        }
    }

    fn map_block_error(
        err: BlockError,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> ErrorV1 {
        let code = match err {
            BlockError::NilId
            | BlockError::DuplicateId
            | BlockError::DefinitionNotFound
            | BlockError::InstanceNotFound
            | BlockError::DefinitionInUse => ErrorCodeV1::InvalidIdentity,
            BlockError::InvalidName => ErrorCodeV1::EmptyDefinitionName,
            BlockError::DuplicateName => ErrorCodeV1::NameCollision,
            BlockError::CycleDetected => ErrorCodeV1::CyclicReference,
            BlockError::NestingDepthExceeded => ErrorCodeV1::NestingDepthExceeded,
            BlockError::CapacityExceeded => ErrorCodeV1::LimitExceeded,
            BlockError::InvalidTransform
            | BlockError::SingularTransform
            | BlockError::NonOrthogonalTransform
            | BlockError::InvalidMirrorNormal => ErrorCodeV1::NonFinite,
        };
        ErrorV1::new(code, correlation, field, err.to_string(), false)
    }

    fn validate_identity(correlation: &CorrelationV1) -> Result<(), ErrorV1> {
        if correlation.session_id == 0
            || correlation.request_id == 0
            || correlation.document_id == NIL_DOCUMENT_ID
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(*correlation),
                FamilyFieldV1::Correlation,
                "Block: correlation identity must be non-nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_metadata_text(
        text: &str,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if text.len() > MAX_BLOCK_DESCRIPTION_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                "Block: text exceeds field limit",
                false,
            ));
        }
        if text.contains('\0') {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                field,
                "Block: text must not contain NUL bytes",
                false,
            ));
        }
        Ok(())
    }

    fn validate_definition_name_field(
        name: &str,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(ErrorV1::new(
                ErrorCodeV1::EmptyDefinitionName,
                correlation,
                FamilyFieldV1::DefinitionName,
                "Block: definition name cannot be empty",
                false,
            ));
        }
        if name.contains('\0') {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                FamilyFieldV1::DefinitionName,
                "Block: definition name must not contain NUL bytes",
                false,
            ));
        }
        if trimmed.len() > MAX_BLOCK_NAME_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                FamilyFieldV1::DefinitionName,
                "Block: definition name exceeds maximum byte length",
                false,
            ));
        }
        if normalize_definition_name(name).is_err() {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                FamilyFieldV1::DefinitionName,
                "Block: definition name contains invalid control characters",
                false,
            ));
        }
        Ok(())
    }

    fn validate_metadata(
        metadata: &BlockMetadataV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        validate_metadata_text(
            &metadata.description,
            correlation,
            FamilyFieldV1::Description,
        )?;
        validate_metadata_text(&metadata.url, correlation, FamilyFieldV1::Url)?;
        validate_metadata_text(
            &metadata.url_description,
            correlation,
            FamilyFieldV1::UrlDescription,
        )?;
        Ok(())
    }

    fn validate_operand_shape(
        operand: &OperandRefV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if operand.object_id == NIL_ID {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                FamilyFieldV1::Operands,
                "Block: an operand identity is nil",
                false,
            ));
        }
        if operand.component.is_some() {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                correlation,
                FamilyFieldV1::Operands,
                "Block: sub-object components cannot be added to a block; select whole objects",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operand_in_table(
        operand: &OperandRefV1,
        block_table: &BlockTable,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        validate_operand_shape(operand, correlation)?;
        if let Some(inst) = block_table.instance(operand.object_id) {
            if !inst.state.is_selectable() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::Operands,
                    "Block: hidden or locked block instances cannot be added to a block",
                    false,
                ));
            }
            if block_table.definition(inst.definition_id).is_none() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::BlockTable,
                    "Block: block instance references an unknown definition",
                    false,
                ));
            }
            return Ok(());
        }
        if let Some(obj) = block_table.non_instance(operand.object_id) {
            if !obj.state.is_selectable() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::Operands,
                    "Block: hidden or locked objects cannot be added to a block",
                    false,
                ));
            }
            return Ok(());
        }
        Err(ErrorV1::new(
            ErrorCodeV1::InvalidIdentity,
            correlation,
            FamilyFieldV1::Operands,
            "Block: selected object is not registered in the block table",
            false,
        ))
    }

    fn operand_record_count(
        operands: &[OperandRefV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let mut records = 0usize;
        for op in operands {
            records = records.checked_add(1).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Operands,
                    "Block: operand count overflows",
                    false,
                )
            })?;
            if op.component.is_some() {
                records = records.checked_add(1).ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Operands,
                        "Block: operand count overflows",
                        false,
                    )
                })?;
            }
        }
        if records > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                FamilyFieldV1::Operands,
                "Block: operand count exceeds limit",
                false,
            ));
        }
        Ok(records)
    }

    fn validate_operand_budget(
        operands: &[OperandRefV1],
        correlation: CorrelationV1,
    ) -> Result<(), ErrorV1> {
        operand_record_count(operands, Some(correlation))?;
        Ok(())
    }

    fn validate_finite_point(
        point: Point3,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
        diagnostic: &str,
    ) -> Result<(), ErrorV1> {
        if !point.iter().all(|v| v.is_finite()) {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                correlation,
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
        BasePoint,
        DefinitionName,
        NameCollision,
        Closed,
    }

    /// One independent Block command session. Owns all state and counters; shares no
    /// mutable state across sessions and uses `BlockTable`'s deterministic maps.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        cplane: CPlaneFrameV1,
        block_table: BlockTable,
        selected_operands: Vec<OperandRefV1>,
        base_point: Option<Point3>,
        default_name: String,
        metadata: BlockMetadataV1,
        pending_collision_name: Option<String>,
        pending_collision_id: Option<BlockDefinitionId>,
        stage: StageV1,
    }

    impl Session {
        /// Validates the initial snapshot and starts either at `BasePoint` (when
        /// preselection is non-empty) or at `SelectObjects` (when empty).
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let selected_operands = validate_input(&input)?;
            let correlation = input.correlation;
            let stage = if selected_operands.is_empty() {
                StageV1::SelectObjects
            } else {
                StageV1::BasePoint
            };
            let default_name = next_free_name(&input.family.block_table);
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                cplane: input.family.cplane,
                block_table: input.family.block_table,
                selected_operands,
                base_point: None,
                default_name,
                metadata: BlockMetadataV1::default(),
                pending_collision_name: None,
                pending_collision_id: None,
                stage,
            };
            let (prompt, actions) = match session.stage {
                StageV1::SelectObjects => (
                    FamilyPromptV1::SelectObjects,
                    vec![ActionV1::ConfirmSelection, ActionV1::Cancel],
                ),
                StageV1::BasePoint
                | StageV1::DefinitionName
                | StageV1::NameCollision
                | StageV1::Closed => (FamilyPromptV1::BasePoint, vec![ActionV1::Cancel]),
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt,
                    diagnostic: None,
                    actions,
                },
            };
            Ok((session, step))
        }

        /// Current prompt if the session is awaiting input.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::SelectObjects => Some(FamilyPromptV1::SelectObjects),
                StageV1::BasePoint => Some(FamilyPromptV1::BasePoint),
                StageV1::DefinitionName => Some(FamilyPromptV1::DefinitionName {
                    default_name: self.default_name.clone(),
                    metadata: self.metadata.clone(),
                }),
                StageV1::NameCollision => {
                    let conflicting_name = self.pending_collision_name.clone()?;
                    let existing_definition_id = self.pending_collision_id?;
                    Some(FamilyPromptV1::NameCollision {
                        conflicting_name,
                        existing_definition_id,
                        choices: [
                            CollisionChoiceV1::Redefine,
                            CollisionChoiceV1::Rename,
                            CollisionChoiceV1::Cancel,
                        ],
                    })
                }
                StageV1::Closed => None,
            }
        }

        /// True once the session has reached `Ready`, `Cancelled`, or a terminal `Refused`.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// The construction plane captured at session start.
        pub fn cplane(&self) -> CPlaneFrameV1 {
            self.cplane
        }

        /// The last accepted event correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Shared block table snapshot captured by this session.
        pub fn block_table(&self) -> &BlockTable {
            &self.block_table
        }

        /// Advances the session by one event. On `Err`, session state and watermark are unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "Block: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "Block: unsupported event schema version",
                ));
            }
            validate_event_bounds(&event)?;
            self.admit(&event.correlation)?;
            let correlation = event.correlation;
            let mut next = self.clone();
            next.correlation = correlation;
            next.revision = correlation.document_revision;

            let outcome = match event.value {
                EventValueV1::Parsed(parsed) => next.feed_parsed(parsed)?,
                EventValueV1::ServiceReply(_) => {
                    return Err(self.error(
                        ErrorCodeV1::UnexpectedService,
                        Some(correlation),
                        FamilyFieldV1::Family,
                        "Block: no service request is pending",
                    ));
                }
            };
            match &outcome {
                StepOutcomeV1::Ready { .. }
                | StepOutcomeV1::NoChange { .. }
                | StepOutcomeV1::Cancelled
                | StepOutcomeV1::Refused { terminal: true, .. } => {
                    next.stage = StageV1::Closed;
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
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let prompt = self.prompt().ok_or_else(|| {
                self.error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "Block: cannot retry without an active prompt",
                )
            })?;
            let actions = self.actions_for_stage();
            Ok(StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
                actions,
            })
        }

        fn actions_for_stage(&self) -> Vec<ActionV1> {
            match self.stage {
                StageV1::SelectObjects => vec![ActionV1::ConfirmSelection, ActionV1::Cancel],
                StageV1::BasePoint => vec![ActionV1::Cancel],
                StageV1::DefinitionName => vec![
                    ActionV1::AcceptDefaultName,
                    ActionV1::SetDescription,
                    ActionV1::SetUrl,
                    ActionV1::SetUrlDescription,
                    ActionV1::Cancel,
                ],
                StageV1::NameCollision => {
                    vec![ActionV1::Redefine, ActionV1::Rename, ActionV1::Cancel]
                }
                StageV1::Closed => Vec::new(),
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
                    "Block: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision != self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "Block: the document revision changed; start a fresh session",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Block: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Block: the request was already accepted",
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
                    "Block: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            if matches!(input, ParsedInputV1::Cancel) {
                return Ok(StepOutcomeV1::Cancelled);
            }
            match self.stage {
                StageV1::SelectObjects => self.feed_select_stage(input),
                StageV1::BasePoint => self.feed_base_point_stage(input),
                StageV1::DefinitionName => self.feed_name_stage(input),
                StageV1::NameCollision => self.feed_collision_stage(input),
                StageV1::Closed => Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "Block: the session is already complete",
                )),
            }
        }

        fn feed_select_stage(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            match input {
                ParsedInputV1::Enter => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Select(operands)
                | ParsedInputV1::Family(FamilyEventV1::SelectObjects(operands)) => {
                    self.accept_selection(operands)
                }
                _ => self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Operands,
                    "Block: select one or more objects first",
                ),
            }
        }

        fn accept_selection(
            &mut self,
            operands: Vec<OperandRefV1>,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let deduped = dedup_operands(&operands);
            if deduped.is_empty() {
                return Ok(StepOutcomeV1::Cancelled);
            }
            for op in &deduped {
                validate_operand_in_table(op, &self.block_table, Some(self.correlation))?;
            }
            self.selected_operands = deduped;
            self.stage = StageV1::BasePoint;
            Ok(StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::BasePoint,
                diagnostic: None,
                actions: self.actions_for_stage(),
            })
        }

        fn feed_base_point_stage(
            &mut self,
            input: ParsedInputV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match input {
                ParsedInputV1::Enter => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Point(pt) | ParsedInputV1::Family(FamilyEventV1::BasePoint(pt)) => {
                    validate_finite_point(
                        pt,
                        Some(self.correlation),
                        FamilyFieldV1::BasePoint,
                        "Block: base point coordinates must be finite",
                    )?;
                    self.base_point = Some(pt);
                    self.stage = StageV1::DefinitionName;
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: FamilyPromptV1::DefinitionName {
                            default_name: self.default_name.clone(),
                            metadata: self.metadata.clone(),
                        },
                        diagnostic: None,
                        actions: self.actions_for_stage(),
                    })
                }
                _ => self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::BasePoint,
                    "Block: pick a 3D base point",
                ),
            }
        }

        fn feed_name_stage(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            match input {
                ParsedInputV1::Enter => {
                    let chosen = self.default_name.clone();
                    self.resolve_definition_name(&chosen)
                }
                ParsedInputV1::Text(name)
                | ParsedInputV1::Family(FamilyEventV1::DefinitionName(name)) => {
                    self.resolve_definition_name(&name)
                }
                ParsedInputV1::Family(FamilyEventV1::SetDescription(text))
                | ParsedInputV1::Option(BlockOptionV1::Description(text)) => {
                    validate_metadata_text(
                        &text,
                        Some(self.correlation),
                        FamilyFieldV1::Description,
                    )?;
                    self.metadata.description = text;
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: FamilyPromptV1::DefinitionName {
                            default_name: self.default_name.clone(),
                            metadata: self.metadata.clone(),
                        },
                        diagnostic: None,
                        actions: self.actions_for_stage(),
                    })
                }
                ParsedInputV1::Family(FamilyEventV1::SetUrl(text))
                | ParsedInputV1::Option(BlockOptionV1::Url(text)) => {
                    validate_metadata_text(&text, Some(self.correlation), FamilyFieldV1::Url)?;
                    self.metadata.url = text;
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: FamilyPromptV1::DefinitionName {
                            default_name: self.default_name.clone(),
                            metadata: self.metadata.clone(),
                        },
                        diagnostic: None,
                        actions: self.actions_for_stage(),
                    })
                }
                ParsedInputV1::Family(FamilyEventV1::SetUrlDescription(text))
                | ParsedInputV1::Option(BlockOptionV1::UrlDescription(text)) => {
                    validate_metadata_text(
                        &text,
                        Some(self.correlation),
                        FamilyFieldV1::UrlDescription,
                    )?;
                    self.metadata.url_description = text;
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: FamilyPromptV1::DefinitionName {
                            default_name: self.default_name.clone(),
                            metadata: self.metadata.clone(),
                        },
                        diagnostic: None,
                        actions: self.actions_for_stage(),
                    })
                }
                _ => self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::DefinitionName,
                    "Block: enter a block definition name",
                ),
            }
        }

        fn resolve_definition_name(&mut self, raw: &str) -> Result<StepOutcomeV1, ErrorV1> {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return self.retry(
                    ErrorCodeV1::EmptyDefinitionName,
                    FamilyFieldV1::DefinitionName,
                    "Block: definition name cannot be empty or whitespace",
                );
            }
            if raw.contains('\0') {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::DefinitionName,
                    "Block: definition name must not contain NUL bytes",
                ));
            }
            if trimmed.len() > MAX_BLOCK_NAME_BYTES {
                return Err(self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::DefinitionName,
                    "Block: definition name exceeds maximum byte length",
                ));
            }
            let Ok(normalized) = normalize_definition_name(raw) else {
                return self.retry(
                    ErrorCodeV1::InvalidIdentity,
                    FamilyFieldV1::DefinitionName,
                    "Block: definition name contains invalid control characters",
                );
            };
            if let Some(existing) = self.block_table.definition_by_name(&normalized) {
                let conflicting_name = existing.name.clone();
                let existing_id = existing.id;
                self.pending_collision_name = Some(conflicting_name.clone());
                self.pending_collision_id = Some(existing_id);
                self.stage = StageV1::NameCollision;
                return Ok(StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::NameCollision {
                        conflicting_name: conflicting_name.clone(),
                        existing_definition_id: existing_id,
                        choices: [
                            CollisionChoiceV1::Redefine,
                            CollisionChoiceV1::Rename,
                            CollisionChoiceV1::Cancel,
                        ],
                    },
                    diagnostic: Some(ErrorV1::new(
                        ErrorCodeV1::NameCollision,
                        Some(self.correlation),
                        FamilyFieldV1::DefinitionName,
                        format!("Block: definition \"{conflicting_name}\" already exists"),
                        true,
                    )),
                    actions: self.actions_for_stage(),
                });
            }
            self.build_plan_outcome(None, normalized)
        }

        fn feed_collision_stage(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            let choice = match input {
                ParsedInputV1::Enter => CollisionChoiceV1::Cancel,
                ParsedInputV1::Family(FamilyEventV1::CollisionChoice(choice)) => choice,
                ParsedInputV1::Text(word) => {
                    let trimmed = word.trim();
                    if trimmed.eq_ignore_ascii_case("Redefine") {
                        CollisionChoiceV1::Redefine
                    } else if trimmed.eq_ignore_ascii_case("Rename") {
                        CollisionChoiceV1::Rename
                    } else if trimmed.eq_ignore_ascii_case("Cancel") {
                        CollisionChoiceV1::Cancel
                    } else {
                        return self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::CollisionChoice,
                            "Block: choose Redefine, Rename, or Cancel",
                        );
                    }
                }
                _ => {
                    return self.retry(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::CollisionChoice,
                        "Block: choose Redefine, Rename, or Cancel",
                    );
                }
            };
            match choice {
                CollisionChoiceV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                CollisionChoiceV1::Rename => {
                    self.pending_collision_name = None;
                    self.pending_collision_id = None;
                    self.stage = StageV1::DefinitionName;
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: FamilyPromptV1::DefinitionName {
                            default_name: self.default_name.clone(),
                            metadata: self.metadata.clone(),
                        },
                        diagnostic: None,
                        actions: self.actions_for_stage(),
                    })
                }
                CollisionChoiceV1::Redefine => {
                    let Some(target_id) = self.pending_collision_id else {
                        return Err(self.error(
                            ErrorCodeV1::OutOfOrderRequest,
                            Some(self.correlation),
                            FamilyFieldV1::CollisionChoice,
                            "Block: no colliding definition is active",
                        ));
                    };
                    let target_name = self
                        .pending_collision_name
                        .clone()
                        .unwrap_or_else(|| self.default_name.clone());
                    for operand in &self.selected_operands {
                        if let Some(inst) = self.block_table.instance(operand.object_id) {
                            match self
                                .block_table
                                .would_create_cycle(target_id, inst.definition_id)
                            {
                                Ok(true) => {
                                    return Ok(StepOutcomeV1::Refused {
                                        error: ErrorV1::new(
                                            ErrorCodeV1::CyclicReference,
                                            Some(self.correlation),
                                            FamilyFieldV1::CollisionChoice,
                                            "Block: redefining this block would create a circular reference",
                                            false,
                                        ),
                                        terminal: true,
                                    });
                                }
                                Ok(false) => {}
                                Err(BlockError::NestingDepthExceeded) => {
                                    return Ok(StepOutcomeV1::Refused {
                                        error: ErrorV1::new(
                                            ErrorCodeV1::NestingDepthExceeded,
                                            Some(self.correlation),
                                            FamilyFieldV1::CollisionChoice,
                                            "Block: redefining this block exceeds maximum nesting depth",
                                            false,
                                        ),
                                        terminal: true,
                                    });
                                }
                                Err(err) => {
                                    return Err(map_block_error(
                                        err,
                                        Some(self.correlation),
                                        FamilyFieldV1::CollisionChoice,
                                    ));
                                }
                            }
                        }
                    }
                    self.build_plan_outcome(Some(target_id), target_name)
                }
            }
        }

        fn build_members(
            &self,
            member_transform: &AffineTransform4x4,
        ) -> Result<Vec<BlockMember>, ErrorV1> {
            let mut members = Vec::with_capacity(self.selected_operands.len());
            for operand in &self.selected_operands {
                if let Some(inst) = self.block_table.instance(operand.object_id) {
                    let relative_tf = member_transform.compose(&inst.transform).map_err(|err| {
                        map_block_error(err, Some(self.correlation), FamilyFieldV1::Plan)
                    })?;
                    members.push(BlockMember {
                        id: operand.object_id,
                        layer_id: inst.layer_id,
                        kind: BlockMemberKind::NestedInstance {
                            instance_id: operand.object_id,
                            definition_id: inst.definition_id,
                            transform: relative_tf,
                        },
                    });
                } else if let Some(obj) = self.block_table.non_instance(operand.object_id) {
                    members.push(BlockMember {
                        id: operand.object_id,
                        layer_id: obj.layer_id,
                        kind: BlockMemberKind::Geometry {
                            object_id: operand.object_id,
                            kind: obj.kind,
                        },
                    });
                } else {
                    return Err(self.error(
                        ErrorCodeV1::InvalidIdentity,
                        Some(self.correlation),
                        FamilyFieldV1::Operands,
                        "Block: selected object is not registered in the block table",
                    ));
                }
            }
            Ok(members)
        }

        fn build_plan_outcome(
            &self,
            redefine_target: Option<BlockDefinitionId>,
            name: String,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let base_point = self.base_point.ok_or_else(|| {
                self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::BasePoint,
                    "Block: base point must be chosen before planning",
                )
            })?;
            let [bx, by, bz] = base_point;
            let member_relative_translation = [-bx, -by, -bz];
            let instance_transform =
                AffineTransform4x4::translation(bx, by, bz).map_err(|err| {
                    map_block_error(err, Some(self.correlation), FamilyFieldV1::BasePoint)
                })?;
            let member_transform =
                AffineTransform4x4::translation(-bx, -by, -bz).map_err(|err| {
                    map_block_error(err, Some(self.correlation), FamilyFieldV1::BasePoint)
                })?;
            let members = self.build_members(&member_transform)?;
            let consume_ids: Vec<ObjectId> =
                self.selected_operands.iter().map(|o| o.object_id).collect();

            // Validate full definition invariants (cycles, nesting depth, capacities) against
            // a scratch clone of the shared BlockTable before emitting the immutable plan.
            let mut trial_table = self.block_table.clone();
            let validation_res = match redefine_target {
                None => {
                    let trial_id = next_trial_definition_id(&trial_table, Some(self.correlation))?;
                    trial_table.add_definition(BlockDefinition {
                        id: trial_id,
                        name: name.clone(),
                        description: self.metadata.description.clone(),
                        url: self.metadata.url.clone(),
                        url_description: self.metadata.url_description.clone(),
                        base_point,
                        link_mode: BlockLinkMode::Embedded,
                        link_path: None,
                        members: members.clone(),
                    })
                }
                Some(target_id) => trial_table
                    .set_definition_members(target_id, members.clone())
                    .and_then(|()| {
                        trial_table.update_definition_metadata(
                            target_id,
                            self.metadata.description.clone(),
                            self.metadata.url.clone(),
                            self.metadata.url_description.clone(),
                            base_point,
                            BlockLinkMode::Embedded,
                            None,
                        )
                    }),
            };
            if let Err(err) = validation_res {
                return match err {
                    BlockError::CycleDetected | BlockError::NestingDepthExceeded => {
                        Ok(StepOutcomeV1::Refused {
                            error: map_block_error(
                                err,
                                Some(self.correlation),
                                FamilyFieldV1::BlockTable,
                            ),
                            terminal: true,
                        })
                    }
                    other => Err(map_block_error(
                        other,
                        Some(self.correlation),
                        FamilyFieldV1::BlockTable,
                    )),
                };
            }

            let action = match redefine_target {
                None => BlockActionV1::CreateDefinition {
                    name,
                    base_point,
                    metadata: self.metadata.clone(),
                    members,
                },
                Some(target_definition_id) => BlockActionV1::RedefineDefinition {
                    target_definition_id,
                    name,
                    base_point,
                    metadata: self.metadata.clone(),
                    members,
                },
            };
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation: self.correlation,
                expected_operands: self.selected_operands.clone(),
                consume_ids,
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::Block {
                    action,
                    instance_translation: base_point,
                    instance_transform,
                    member_relative_translation,
                    member_transform,
                },
            };
            plan.validate()?;
            Ok(StepOutcomeV1::Ready { plan })
        }
    }

    fn next_trial_definition_id(
        table: &BlockTable,
        correlation: Option<CorrelationV1>,
    ) -> Result<BlockDefinitionId, ErrorV1> {
        if let Some(last) = table.definitions().map(|d| d.id).max() {
            if let Some(next) = last.checked_add(1) {
                return Ok(next);
            }
        } else {
            return Ok(1);
        }
        for candidate in 1..=u64::MAX {
            if table.definition(candidate).is_none() {
                return Ok(candidate);
            }
        }
        Err(ErrorV1::new(
            ErrorCodeV1::LimitExceeded,
            correlation,
            FamilyFieldV1::BlockTable,
            "Block: no unused definition identifier is available",
            false,
        ))
    }

    fn next_free_name(table: &BlockTable) -> String {
        let mut n = 1usize;
        loop {
            let candidate = format!("Block {n:02}");
            if table.definition_by_name(&candidate).is_none() {
                return candidate;
            }
            n = n.saturating_add(1);
        }
    }

    fn dedup_operands(operands: &[OperandRefV1]) -> Vec<OperandRefV1> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::with_capacity(operands.len());
        for operand in operands {
            if seen.insert(operand.object_id) {
                out.push(*operand);
            }
        }
        out
    }

    fn validate_input(input: &InputV1) -> Result<Vec<OperandRefV1>, ErrorV1> {
        let corr = Some(input.correlation);
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "Block: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                corr,
                FamilyFieldV1::RequestId,
                "Block: begin uses request 1",
                false,
            ));
        }
        let op_records = operand_record_count(&input.operands, corr)?;
        let total_records = op_records
            .checked_add(input.family.block_table.definition_count())
            .ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::BlockTable,
                    "Block: aggregate record count overflows",
                    false,
                )
            })?;
        if total_records > MAX_RECORDS.saturating_mul(2) {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                FamilyFieldV1::BlockTable,
                "Block: input envelope exceeds aggregate record limit",
                false,
            ));
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                corr,
                FamilyFieldV1::CPlane,
                "Block: construction plane is not finite",
                false,
            ));
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    corr,
                    FamilyFieldV1::CPlane,
                    "Block: input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::CPlane,
                    "Block: input frame disagrees with family cplane",
                    false,
                ));
            }
        }
        for operand in &input.operands {
            validate_operand_in_table(operand, &input.family.block_table, corr)?;
        }
        Ok(dedup_operands(&input.operands))
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let corr = Some(event.correlation);
        match &event.value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Text(text) => {
                    validate_metadata_text(text, corr, FamilyFieldV1::Text)?
                }
                ParsedInputV1::Point(pt) => validate_finite_point(
                    *pt,
                    corr,
                    FamilyFieldV1::BasePoint,
                    "Block: point coordinates must be finite",
                )?,
                ParsedInputV1::Scalar(val) => {
                    if !val.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::Family,
                            "Block: scalar is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(operands, event.correlation)?;
                    for op in operands {
                        validate_operand_shape(op, corr)?;
                    }
                }
                ParsedInputV1::Option(opt) => match opt {
                    BlockOptionV1::Description(s) => {
                        validate_metadata_text(s, corr, FamilyFieldV1::Description)?
                    }
                    BlockOptionV1::Url(s) => validate_metadata_text(s, corr, FamilyFieldV1::Url)?,
                    BlockOptionV1::UrlDescription(s) => {
                        validate_metadata_text(s, corr, FamilyFieldV1::UrlDescription)?
                    }
                },
                ParsedInputV1::Family(fam) => match fam {
                    FamilyEventV1::SelectObjects(operands) => {
                        validate_operand_budget(operands, event.correlation)?;
                        for op in operands {
                            validate_operand_shape(op, corr)?;
                        }
                    }
                    FamilyEventV1::BasePoint(pt) => validate_finite_point(
                        *pt,
                        corr,
                        FamilyFieldV1::BasePoint,
                        "Block: base point coordinates must be finite",
                    )?,
                    FamilyEventV1::DefinitionName(s) => {
                        validate_metadata_text(s, corr, FamilyFieldV1::DefinitionName)?
                    }
                    FamilyEventV1::SetDescription(s) => {
                        validate_metadata_text(s, corr, FamilyFieldV1::Description)?
                    }
                    FamilyEventV1::SetUrl(s) => {
                        validate_metadata_text(s, corr, FamilyFieldV1::Url)?
                    }
                    FamilyEventV1::SetUrlDescription(s) => {
                        validate_metadata_text(s, corr, FamilyFieldV1::UrlDescription)?
                    }
                    FamilyEventV1::CollisionChoice(_) => {}
                },
                ParsedInputV1::Enter | ParsedInputV1::Cancel => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        corr,
                        FamilyFieldV1::SchemaVersion,
                        "Block: unsupported service reply schema version",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }
}
