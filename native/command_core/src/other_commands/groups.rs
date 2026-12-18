//! Offline V1 command admission, target resolution, and membership planning for
//! `Group`, `AddToGroup`, `RemoveFromGroup`, `SetGroupName`, `Ungroup`, and
//! `UngroupAll` (#721).
//!
//! Public source authority: `narwhal3d/commands.py` (`GroupCmd`, `AddToGroupCmd`,
//! `RemoveFromGroupCmd`, `SetGroupNameCmd`, `UngroupCmd`, `UngroupAllCmd`).
//! Compatibility choices not documented by the reference CAD application are
//! explicitly marked `OURS:`.
//!
//! # Honest Activation Boundary
//!
//! This module is a pure-Rust, offline command-state and planning foundation
//! local to `command_core`. It does not depend on `application_core`, does not
//! store or mutate document tables, does not allocate production group/object
//! IDs, and does not register a C ABI export or production `CommandId`. Runtime
//! activation and Python retirement remain deferred until separately qualified
//! host integration.

pub mod v1 {
    use crate::protocol::strip;
    use std::collections::{BTreeMap, BTreeSet, VecDeque};

    /// Required V1 schema version for all inputs, events, service messages, steps, plans, and errors.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS: maximum total records across nested operand, component, object, group,
    /// membership, rename, copy, and action lists.
    pub const MAX_TOTAL_RECORDS: usize = 65_536;

    /// OURS: maximum planned output instances (new groups + ungrouped copies).
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS: maximum UTF-8 byte length for any single text field.
    pub const MAX_TEXT_FIELD_BYTES: usize = 16_384;

    /// OURS: maximum aggregate UTF-8 byte length across text/payload fields in one envelope.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES: usize = 33_554_432;

    const NIL_ID: [u8; 16] = [0u8; 16];

    /// Three-dimensional point or vector in model coordinates.
    pub type Point3 = [f64; 3];

    /// Non-nil stable object identifier.
    pub type ObjectIdV1 = [u8; 16];

    /// Non-nil stable group identifier.
    pub type GroupIdV1 = [u8; 16];

    /// Non-nil stable layer identifier.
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

    /// Group-family command admitted by this module.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum GroupOperationV1 {
        Group,
        AddToGroup,
        RemoveFromGroup,
        SetGroupName,
        Ungroup,
        UngroupAll,
    }

    impl GroupOperationV1 {
        fn label(self) -> &'static str {
            match self {
                Self::Group => "Group",
                Self::AddToGroup => "AddToGroup",
                Self::RemoveFromGroup => "RemoveFromGroup",
                Self::SetGroupName => "SetGroupName",
                Self::Ungroup => "Ungroup",
                Self::UngroupAll => "UngroupAll",
            }
        }
    }

    /// Immutable snapshot of one document object and its ordered group memberships.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ObjectFactV1 {
        pub id: ObjectIdV1,
        pub name: String,
        pub memberships: Vec<GroupIdV1>,
    }

    /// Immutable snapshot of one document group-table row.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct GroupFactV1 {
        pub id: GroupIdV1,
        pub index: u32,
        pub name: String,
    }

    /// Initial command options supplied at `Session::begin`.
    ///
    /// OURS: `RemoveFromGroup.Copy` defaults to `false` (No) because persisted
    /// `RememberCopyOptions` is not wired here (`narwhal3d/commands.py:RemoveFromGroupCmd`).
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct GroupOptionsV1 {
        pub copy: bool,
    }

    /// Family-specific initial snapshot for the group command family.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyInputV1 {
        pub operation: GroupOperationV1,
        pub objects: Vec<ObjectFactV1>,
        pub groups: Vec<GroupFactV1>,
        pub options: GroupOptionsV1,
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

    /// Typed target-group specification supplied at group-target prompts.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum TargetGroupRefV1 {
        ByName(String),
        ByGroupId(GroupIdV1),
        ByMemberIds(Vec<ObjectIdV1>),
    }

    /// Family-typed interactive input options and selection actions.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyOptionActionV1 {
        ObjectSelection(Vec<ObjectIdV1>),
        TargetGroup(TargetGroupRefV1),
        NewGroupName(String),
        Copy(bool),
        ConfirmSelection,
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
        ResolveGroupTarget,
        /// OURS: distinct kind discriminator for wrong-kind refusal control testing.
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

    /// Service request payload asking the host service to resolve/confirm target group IDs.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        ResolveGroupTarget {
            target_name: String,
            target_group_ids: Vec<GroupIdV1>,
            ordered_object_ids: Vec<ObjectIdV1>,
            group_facts: Vec<GroupFactV1>,
        },
    }

    /// Versioned service request emitted via [`StepOutcomeV1::AwaitService`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Typed service reply payload for group target resolution.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceResultV1 {
        GroupTargetResolved { group_ids: Vec<GroupIdV1> },
        NamedRefusal { error: ErrorV1 },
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

    /// Versioned event delivered to [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Prompt emitted while awaiting interactive input.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectObjectsToAdd {
            text: String,
            staged_ids: Vec<ObjectIdV1>,
        },
        SelectTargetGroupForAdd {
            text: String,
            staged_object_ids: Vec<ObjectIdV1>,
        },
        SelectGroupForRemove {
            text: String,
            copy: bool,
        },
        SelectObjectsToRemove {
            text: String,
            target_group_id: GroupIdV1,
            copy: bool,
            staged_ids: Vec<ObjectIdV1>,
        },
        SelectGroupsToName {
            text: String,
            staged_object_ids: Vec<ObjectIdV1>,
        },
        EnterNewGroupName {
            text: String,
            selected_group_ids: Vec<GroupIdV1>,
        },
    }

    /// Source-compatible session actions offered at prompts.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        ConfirmSelection,
        Cancel,
        ToggleCopy,
    }

    /// Typed reasons a group command completes with no document mutation and no plan.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        AlreadyInTargetGroup { message: String },
        NoMembersInTargetGroup { message: String },
        AlreadyNamed { message: String },
        NotInAnyGroup { message: String },
    }

    /// Document history-record intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Fresh-ID intent for creating one new named group with initial members.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct NewGroupV1 {
        pub local_result_token: u64,
        pub name: String,
        pub members: Vec<ObjectIdV1>,
    }

    /// Intent to rename an existing surviving group-table row.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct GroupRenameV1 {
        pub id: GroupIdV1,
        pub expected_old_name: String,
        pub new_name: String,
    }

    /// Directed membership edge between one object and one existing group.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct MembershipV1 {
        pub object_id: ObjectIdV1,
        pub group_id: GroupIdV1,
    }

    /// Fresh-ID copy intent for `RemoveFromGroup` with `Copy=Yes`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct UngroupedCopyV1 {
        pub source_id: ObjectIdV1,
        pub excluded_group_id: GroupIdV1,
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPlanV1 {
        GroupChanges {
            group_creations: Vec<NewGroupV1>,
            group_renames: Vec<GroupRenameV1>,
            membership_adds: Vec<MembershipV1>,
            membership_removes: Vec<MembershipV1>,
            copy_requests: Vec<UngroupedCopyV1>,
        },
    }

    /// Immutable versioned execution intent emitted on [`StepOutcomeV1::Ready`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<[u8; 16]>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    /// Typed error codes for structural, correlation, service, and group-family rejections.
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
        AmbiguousGroupName,
        MissingTarget,
        EmptyResolvedSelection,
        NameCollision,
    }

    /// Field discriminator identifying which part of an envelope or state triggered an error.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Session,
        Correlation,
        Operands,
        Frame,
        Objects,
        Groups,
        TargetGroup,
        NewGroupName,
        Options,
        EventValue,
        ServiceReply,
        Plan,
        ConsumeIds,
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

    /// Versioned step returned by [`Session::begin`] and [`Session::feed`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum AddTargetResolution {
        ExistingGroup(GroupIdV1),
        NewGroup { name: String },
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum PendingServiceKind {
        AddToGroup {
            ordered_object_ids: Vec<ObjectIdV1>,
            target: AddTargetResolution,
            request: ServiceRequestV1,
        },
        RemoveFromGroup {
            target_group_id: GroupIdV1,
            ordered_object_ids: Vec<ObjectIdV1>,
            copy: bool,
            request: ServiceRequestV1,
        },
        SetGroupName {
            selected_group_ids: Vec<GroupIdV1>,
            survivor_id: GroupIdV1,
            new_name: String,
            request: ServiceRequestV1,
        },
    }

    impl PendingServiceKind {
        fn request(&self) -> &ServiceRequestV1 {
            match self {
                Self::AddToGroup { request, .. }
                | Self::RemoveFromGroup { request, .. }
                | Self::SetGroupName { request, .. } => request,
            }
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Phase {
        AddSelectObjects {
            staged_object_ids: Vec<ObjectIdV1>,
        },
        AddSelectTarget {
            staged_object_ids: Vec<ObjectIdV1>,
        },
        RemoveSelectGroup,
        RemoveSelectObjects {
            target_group_id: GroupIdV1,
            staged_object_ids: Vec<ObjectIdV1>,
        },
        SetNameSelectGroups {
            staged_object_ids: Vec<ObjectIdV1>,
        },
        SetNameEnterNewName {
            selected_group_ids: Vec<GroupIdV1>,
        },
        AwaitService(PendingServiceKind),
        Closed,
    }

    /// Independent offline state machine for the six group-family commands.
    ///
    /// Each `Session` owns its own snapshot, request watermark, service-request
    /// counter, and options; independent sessions share no mutable state.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        next_local_result_token: u64,
        operation: GroupOperationV1,
        copy: bool,
        objects: Vec<ObjectFactV1>,
        object_pos_by_id: BTreeMap<ObjectIdV1, usize>,
        groups: Vec<GroupFactV1>,
        group_pos_by_id: BTreeMap<GroupIdV1, usize>,
        operand_revisions: BTreeMap<ObjectIdV1, u64>,
        phase: Phase,
    }

    impl PlanV1 {
        /// Validates all V1 structural, version, identity, bounds, and group-plan invariants.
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
                    "group plans require ExistingSingleRecordOnApply history intent",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "group plans must leave consume_ids empty (group rows and originals are retained)",
                    false,
                ));
            }

            let mut records = 0usize;
            let mut payload_bytes = 0usize;
            validate_operands(&self.expected_operands, &mut records, corr)?;

            let FamilyPlanV1::GroupChanges {
                group_creations,
                group_renames,
                membership_adds,
                membership_removes,
                copy_requests,
            } = &self.family;

            let planned_outputs = group_creations
                .len()
                .checked_add(copy_requests.len())
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Plan,
                        "planned output instance count overflowed",
                        false,
                    )
                })?;
            if planned_outputs > MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    format!(
                        "planned output instances {planned_outputs} exceeds MAX_OUTPUT_INSTANCES ({MAX_OUTPUT_INSTANCES})"
                    ),
                    false,
                ));
            }

            add_record_count(
                &mut records,
                group_creations.len(),
                corr,
                FamilyFieldV1::Plan,
            )?;
            let mut seen_tokens = BTreeSet::new();
            for creation in group_creations {
                if creation.local_result_token == 0
                    || !seen_tokens.insert(creation.local_result_token)
                {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Plan,
                        "new group local_result_token must be nonzero and unique",
                        false,
                    ));
                }
                if creation.name.trim().is_empty() {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::MissingTarget,
                        corr,
                        FamilyFieldV1::NewGroupName,
                        "new group name cannot be blank",
                        false,
                    ));
                }
                validate_text_field(
                    &creation.name,
                    &mut payload_bytes,
                    corr,
                    FamilyFieldV1::NewGroupName,
                )?;
                if creation.members.is_empty() {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::EmptyResolvedSelection,
                        corr,
                        FamilyFieldV1::Plan,
                        "new group creation must include at least one member",
                        false,
                    ));
                }
                add_record_count(
                    &mut records,
                    creation.members.len(),
                    corr,
                    FamilyFieldV1::Plan,
                )?;
                let mut seen_members = BTreeSet::new();
                for &member in &creation.members {
                    if member == NIL_ID || !seen_members.insert(member) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Plan,
                            "new group members must be non-nil and unique",
                            false,
                        ));
                    }
                }
            }

            add_record_count(&mut records, group_renames.len(), corr, FamilyFieldV1::Plan)?;
            let mut seen_renames = BTreeSet::new();
            for rename in group_renames {
                if rename.id == NIL_ID || !seen_renames.insert(rename.id) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Plan,
                        "group rename IDs must be non-nil and unique",
                        false,
                    ));
                }
                validate_text_field(
                    &rename.expected_old_name,
                    &mut payload_bytes,
                    corr,
                    FamilyFieldV1::Plan,
                )?;
                if rename.new_name.trim().is_empty() {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::MissingTarget,
                        corr,
                        FamilyFieldV1::NewGroupName,
                        "renamed group name cannot be blank",
                        false,
                    ));
                }
                validate_text_field(
                    &rename.new_name,
                    &mut payload_bytes,
                    corr,
                    FamilyFieldV1::NewGroupName,
                )?;
            }

            validate_membership_edges(
                membership_adds,
                &mut records,
                corr,
                "membership_adds must have non-nil unique (object_id, group_id) edges",
            )?;
            validate_membership_edges(
                membership_removes,
                &mut records,
                corr,
                "membership_removes must have non-nil unique (object_id, group_id) edges",
            )?;

            add_record_count(&mut records, copy_requests.len(), corr, FamilyFieldV1::Plan)?;
            for copy_req in copy_requests {
                if copy_req.source_id == NIL_ID || copy_req.excluded_group_id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Plan,
                        "copy_request source_id and excluded_group_id must be non-nil",
                        false,
                    ));
                }
            }

            if group_creations.is_empty()
                && group_renames.is_empty()
                && membership_adds.is_empty()
                && membership_removes.is_empty()
                && copy_requests.is_empty()
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::EmptyResolvedSelection,
                    corr,
                    FamilyFieldV1::Plan,
                    "group plan must contain at least one change",
                    false,
                ));
            }

            Ok(())
        }
    }

    impl Session {
        /// Validates the complete V1 initial snapshot and begins a group-family session.
        ///
        /// - `Group`, `Ungroup`, and `UngroupAll` are zero-step selection-driven
        ///   commands that finish immediately in `begin` (`Ready`, `NoChange`, or
        ///   terminal `Refused`).
        /// - `AddToGroup`, `RemoveFromGroup`, and `SetGroupName` consume valid
        ///   preselection from `operands` when present, prompt for missing inputs,
        ///   and correlate target resolution through `ResolveGroupTarget` before
        ///   emitting `PlanV1`.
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
            if let Some(frame) = &input.frame {
                validate_frame(frame, corr)?;
            }

            let mut records = 0usize;
            let mut payload_bytes = 0usize;
            validate_operands(&input.operands, &mut records, corr)?;
            let ValidatedSnapshot {
                object_pos_by_id,
                group_pos_by_id,
                operand_revisions,
            } = validate_begin_snapshot(
                &input.operands,
                &input.family.objects,
                &input.family.groups,
                &mut records,
                &mut payload_bytes,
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

            let mut session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                next_local_result_token: 1,
                operation: input.family.operation,
                copy: input.family.options.copy,
                objects: input.family.objects,
                object_pos_by_id,
                groups: input.family.groups,
                group_pos_by_id,
                operand_revisions,
                phase: Phase::Closed,
            };

            let preselected_ids =
                resolve_operand_object_ids(&input.operands, &session.object_pos_by_id);

            match session.operation {
                GroupOperationV1::Group => {
                    if input.operands.is_empty() {
                        return Ok(refuse_terminal(
                            session,
                            input.correlation,
                            ErrorCodeV1::EmptyResolvedSelection,
                            FamilyFieldV1::Operands,
                            "Group: select the objects to group first (nothing is selected)",
                        ));
                    }
                    if preselected_ids.is_empty() {
                        return Ok(refuse_terminal(
                            session,
                            input.correlation,
                            ErrorCodeV1::EmptyResolvedSelection,
                            FamilyFieldV1::Operands,
                            "Group: the selection resolves to no objects in the document",
                        ));
                    }
                    let gname = session.next_auto_group_name();
                    let token = session.allocate_local_result_token(corr)?;
                    let expected_operands = session.operands_for_ids(&preselected_ids);
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: input.correlation,
                        expected_operands,
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::GroupChanges {
                            group_creations: vec![NewGroupV1 {
                                local_result_token: token,
                                name: gname,
                                members: preselected_ids,
                            }],
                            group_renames: Vec::new(),
                            membership_adds: Vec::new(),
                            membership_removes: Vec::new(),
                            copy_requests: Vec::new(),
                        },
                    };
                    plan.validate()?;
                    Ok((
                        session,
                        StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: input.correlation,
                            outcome: StepOutcomeV1::Ready { plan },
                        },
                    ))
                }
                GroupOperationV1::Ungroup => {
                    if input.operands.is_empty() {
                        return Ok(refuse_terminal(
                            session,
                            input.correlation,
                            ErrorCodeV1::EmptyResolvedSelection,
                            FamilyFieldV1::Operands,
                            "Ungroup: select the objects to ungroup first (nothing is selected)",
                        ));
                    }
                    if preselected_ids.is_empty() {
                        return Ok(refuse_terminal(
                            session,
                            input.correlation,
                            ErrorCodeV1::EmptyResolvedSelection,
                            FamilyFieldV1::Operands,
                            "Ungroup: the selection resolves to no objects in the document",
                        ));
                    }
                    let mut membership_removes = Vec::new();
                    let mut removed_objects = Vec::new();
                    for oid in &preselected_ids {
                        if let Some(obj) = session.object_by_id(*oid) {
                            let mut seen_gids = BTreeSet::new();
                            let mut had_any = false;
                            for &gid in &obj.memberships {
                                if seen_gids.insert(gid) {
                                    membership_removes.push(MembershipV1 {
                                        object_id: obj.id,
                                        group_id: gid,
                                    });
                                    had_any = true;
                                }
                            }
                            if had_any {
                                removed_objects.push(obj.id);
                            }
                        }
                    }
                    if membership_removes.is_empty() {
                        return Ok((
                            session,
                            StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation: input.correlation,
                                outcome: StepOutcomeV1::NoChange {
                                    reason: FamilyNoChangeV1::NotInAnyGroup {
                                        message: "Ungroup: the selection was not in any group (nothing to remove)".to_owned(),
                                    },
                                },
                            },
                        ));
                    }
                    let expected_operands = session.operands_for_ids(&removed_objects);
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: input.correlation,
                        expected_operands,
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::GroupChanges {
                            group_creations: Vec::new(),
                            group_renames: Vec::new(),
                            membership_adds: Vec::new(),
                            membership_removes,
                            copy_requests: Vec::new(),
                        },
                    };
                    plan.validate()?;
                    Ok((
                        session,
                        StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: input.correlation,
                            outcome: StepOutcomeV1::Ready { plan },
                        },
                    ))
                }
                GroupOperationV1::UngroupAll => {
                    if input.operands.is_empty() {
                        return Ok(refuse_terminal(
                            session,
                            input.correlation,
                            ErrorCodeV1::EmptyResolvedSelection,
                            FamilyFieldV1::Operands,
                            "UngroupAll: select the group to ungroup first (nothing is selected)",
                        ));
                    }
                    if preselected_ids.is_empty() {
                        return Ok(refuse_terminal(
                            session,
                            input.correlation,
                            ErrorCodeV1::EmptyResolvedSelection,
                            FamilyFieldV1::Operands,
                            "UngroupAll: the selection resolves to no objects in the document",
                        ));
                    }
                    let mut seeds = BTreeSet::new();
                    for oid in &preselected_ids {
                        if let Some(obj) = session.object_by_id(*oid) {
                            seeds.extend(obj.memberships.iter().copied());
                        }
                    }
                    if seeds.is_empty() {
                        return Ok((
                            session,
                            StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation: input.correlation,
                                outcome: StepOutcomeV1::NoChange {
                                    reason: FamilyNoChangeV1::NotInAnyGroup {
                                        message: "UngroupAll: the selection is not in any group (nothing to remove)".to_owned(),
                                    },
                                },
                            },
                        ));
                    }
                    let component = session.connected_group_component(seeds);
                    let mut membership_removes = Vec::new();
                    let mut affected_objects = Vec::new();
                    for obj in &session.objects {
                        let mut seen_gids = BTreeSet::new();
                        let mut touched = false;
                        for &gid in &obj.memberships {
                            if component.contains(&gid) && seen_gids.insert(gid) {
                                membership_removes.push(MembershipV1 {
                                    object_id: obj.id,
                                    group_id: gid,
                                });
                                touched = true;
                            }
                        }
                        if touched {
                            affected_objects.push(obj.id);
                        }
                    }
                    if membership_removes.is_empty() {
                        return Ok((
                            session,
                            StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation: input.correlation,
                                outcome: StepOutcomeV1::NoChange {
                                    reason: FamilyNoChangeV1::NotInAnyGroup {
                                        message: "UngroupAll: no grouped objects were found"
                                            .to_owned(),
                                    },
                                },
                            },
                        ));
                    }
                    let expected_operands = session.operands_for_ids(&affected_objects);
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: input.correlation,
                        expected_operands,
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::GroupChanges {
                            group_creations: Vec::new(),
                            group_renames: Vec::new(),
                            membership_adds: Vec::new(),
                            membership_removes,
                            copy_requests: Vec::new(),
                        },
                    };
                    plan.validate()?;
                    Ok((
                        session,
                        StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: input.correlation,
                            outcome: StepOutcomeV1::Ready { plan },
                        },
                    ))
                }
                GroupOperationV1::AddToGroup => {
                    if !input.operands.is_empty() {
                        if preselected_ids.is_empty() {
                            return Ok(refuse_terminal(
                                session,
                                input.correlation,
                                ErrorCodeV1::EmptyResolvedSelection,
                                FamilyFieldV1::Operands,
                                "AddToGroup: the selection resolves to no objects",
                            ));
                        }
                        session.phase = Phase::AddSelectTarget {
                            staged_object_ids: preselected_ids,
                        };
                    } else {
                        session.phase = Phase::AddSelectObjects {
                            staged_object_ids: Vec::new(),
                        };
                    }
                    let step = session.prompt_step(input.correlation, None);
                    Ok((session, step))
                }
                GroupOperationV1::RemoveFromGroup => {
                    if !input.operands.is_empty() {
                        if preselected_ids.is_empty() {
                            return Ok(refuse_terminal(
                                session,
                                input.correlation,
                                ErrorCodeV1::EmptyResolvedSelection,
                                FamilyFieldV1::Operands,
                                "RemoveFromGroup: the selection resolves to no objects",
                            ));
                        }
                        match session.resolve_single_group_from_objects(&preselected_ids) {
                            Ok(target_group_id) => {
                                session.phase = Phase::RemoveSelectObjects {
                                    target_group_id,
                                    staged_object_ids: Vec::new(),
                                };
                            }
                            Err((code, field, msg)) => {
                                return Ok(refuse_terminal(
                                    session,
                                    input.correlation,
                                    code,
                                    field,
                                    msg,
                                ));
                            }
                        }
                    } else {
                        session.phase = Phase::RemoveSelectGroup;
                    }
                    let step = session.prompt_step(input.correlation, None);
                    Ok((session, step))
                }
                GroupOperationV1::SetGroupName => {
                    if !input.operands.is_empty() {
                        if preselected_ids.is_empty() {
                            return Ok(refuse_terminal(
                                session,
                                input.correlation,
                                ErrorCodeV1::EmptyResolvedSelection,
                                FamilyFieldV1::Operands,
                                "SetGroupName: the selection resolves to no objects",
                            ));
                        }
                        let selected_group_ids = session.group_ids_from_objects(&preselected_ids);
                        if selected_group_ids.is_empty() {
                            return Ok(refuse_terminal(
                                session,
                                input.correlation,
                                ErrorCodeV1::EmptyResolvedSelection,
                                FamilyFieldV1::Operands,
                                "SetGroupName: the selection is not in a group",
                            ));
                        }
                        session.phase = Phase::SetNameEnterNewName { selected_group_ids };
                    } else {
                        session.phase = Phase::SetNameSelectGroups {
                            staged_object_ids: Vec::new(),
                        };
                    }
                    let step = session.prompt_step(input.correlation, None);
                    Ok((session, step))
                }
            }
        }

        /// Advances a live session with one parsed user input or one correlated
        /// service reply. Any rejected `Err` leaves session state and request
        /// watermarks completely unchanged.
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

            // 2. Envelope schema version, payload bounds, and finiteness before identity/sequence.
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
            validate_event_value(&event.value, corr)?;

            // 3. Identity, revision, and strictly consecutive request_id checks.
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

            // 4. Phase dispatch (validates service-reply vs no-service phase).
            match event.value {
                EventValueV1::ServiceReply(reply) => {
                    self.handle_service_reply(event.correlation, reply)
                }
                EventValueV1::Parsed(parsed) => self.handle_parsed_input(event.correlation, parsed),
            }
        }

        fn close_cancelled(&mut self, correlation: CorrelationV1) -> StepV1 {
            self.last_request_id = correlation.request_id;
            self.phase = Phase::Closed;
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::Cancelled,
            }
        }

        fn close_refused(
            &mut self,
            correlation: CorrelationV1,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: impl Into<String>,
        ) -> StepV1 {
            self.last_request_id = correlation.request_id;
            self.phase = Phase::Closed;
            let error = ErrorV1::new(code, Some(correlation), field, diagnostic, false);
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::Refused {
                    error,
                    terminal: true,
                },
            }
        }

        fn retry_prompt(
            &mut self,
            correlation: CorrelationV1,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: impl Into<String>,
        ) -> StepV1 {
            self.last_request_id = correlation.request_id;
            let diag = ErrorV1::new(code, Some(correlation), field, diagnostic, true);
            self.prompt_step(correlation, Some(diag))
        }

        fn resolve_set_name_typed_group(
            &mut self,
            correlation: CorrelationV1,
            trimmed: &str,
        ) -> StepV1 {
            let matches = self.group_indices_by_name(trimmed);
            if matches.is_empty() {
                return self.close_refused(
                    correlation,
                    ErrorCodeV1::MissingTarget,
                    FamilyFieldV1::TargetGroup,
                    "Not a group name.",
                );
            }
            if matches.len() > 1 {
                let shown = preview_name(trimmed);
                return self.close_refused(
                    correlation,
                    ErrorCodeV1::AmbiguousGroupName,
                    FamilyFieldV1::TargetGroup,
                    format!(
                        "SetGroupName: group name {shown:?} is ambiguous ({} matches)",
                        matches.len()
                    ),
                );
            }
            if let Some(group) = matches.first().and_then(|&pos| self.groups.get(pos)) {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::SetNameEnterNewName {
                    selected_group_ids: vec![group.id],
                };
                return self.prompt_step(correlation, None);
            }
            self.close_refused(
                correlation,
                ErrorCodeV1::MissingTarget,
                FamilyFieldV1::TargetGroup,
                "Not a group name.",
            )
        }

        fn handle_parsed_input(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
            if matches!(self.phase, Phase::AwaitService(_)) {
                return match parsed {
                    ParsedInputV1::Cancel => Ok(self.close_cancelled(correlation)),
                    _ => Err(ErrorV1::new(
                        ErrorCodeV1::OutOfOrderRequest,
                        corr,
                        FamilyFieldV1::EventValue,
                        "session is awaiting ResolveGroupTarget service reply; only the pending reply or Cancel is accepted",
                        false,
                    )),
                };
            }

            if matches!(parsed, ParsedInputV1::Cancel) {
                return Ok(self.close_cancelled(correlation));
            }

            if let ParsedInputV1::Family(FamilyOptionActionV1::Copy(next_copy)) = parsed {
                if self.operation == GroupOperationV1::RemoveFromGroup {
                    self.last_request_id = correlation.request_id;
                    self.copy = next_copy;
                    return Ok(self.prompt_step(correlation, None));
                }
                return Ok(self.retry_prompt(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Options,
                    format!(
                        "{}: the Copy option is not supported for this command",
                        self.operation.label()
                    ),
                ));
            }

            match self.phase.clone() {
                Phase::AddSelectObjects { staged_object_ids } => {
                    self.feed_select_objects(correlation, staged_object_ids, parsed, false)
                }
                Phase::AddSelectTarget { staged_object_ids } => {
                    self.feed_add_target(correlation, staged_object_ids, parsed)
                }
                Phase::RemoveSelectGroup => self.feed_remove_group_target(correlation, parsed),
                Phase::RemoveSelectObjects {
                    target_group_id,
                    staged_object_ids,
                } => self.feed_remove_objects(
                    correlation,
                    target_group_id,
                    staged_object_ids,
                    parsed,
                ),
                Phase::SetNameSelectGroups { staged_object_ids } => {
                    self.feed_select_objects(correlation, staged_object_ids, parsed, true)
                }
                Phase::SetNameEnterNewName { selected_group_ids } => {
                    self.feed_set_name_new_name(correlation, selected_group_ids, parsed)
                }
                Phase::AwaitService(_) | Phase::Closed => Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    corr,
                    FamilyFieldV1::Session,
                    "session is not awaiting input",
                    false,
                )),
            }
        }

        fn feed_select_objects(
            &mut self,
            correlation: CorrelationV1,
            mut staged_object_ids: Vec<ObjectIdV1>,
            parsed: ParsedInputV1,
            is_set_group_name: bool,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
            match parsed {
                ParsedInputV1::Family(FamilyOptionActionV1::ObjectSelection(ids)) => {
                    let resolved = self.resolve_raw_object_ids(&ids);
                    if resolved.is_empty() {
                        self.last_request_id = correlation.request_id;
                        let diag = ErrorV1::new(
                            ErrorCodeV1::EmptyResolvedSelection,
                            corr,
                            FamilyFieldV1::Operands,
                            "selection resolved to no document objects",
                            true,
                        );
                        return Ok(self.prompt_step(correlation, Some(diag)));
                    }
                    merge_unique_ids(&mut staged_object_ids, &resolved);
                    self.last_request_id = correlation.request_id;
                    self.set_object_staging_phase(staged_object_ids, is_set_group_name);
                    Ok(self.prompt_step(correlation, None))
                }
                ParsedInputV1::Select(operands) => {
                    let batch_revs = self.check_operand_revisions(&operands, corr)?;
                    let resolved = resolve_operand_object_ids(&operands, &self.object_pos_by_id);
                    if resolved.is_empty() {
                        self.last_request_id = correlation.request_id;
                        let diag = ErrorV1::new(
                            ErrorCodeV1::EmptyResolvedSelection,
                            corr,
                            FamilyFieldV1::Operands,
                            "selection resolved to no document objects",
                            true,
                        );
                        return Ok(self.prompt_step(correlation, Some(diag)));
                    }
                    self.record_operand_revisions(batch_revs);
                    merge_unique_ids(&mut staged_object_ids, &resolved);
                    self.last_request_id = correlation.request_id;
                    self.set_object_staging_phase(staged_object_ids, is_set_group_name);
                    Ok(self.prompt_step(correlation, None))
                }
                ParsedInputV1::Text(raw) => {
                    let trimmed = strip(&raw);
                    if trimmed.is_empty() {
                        if is_set_group_name {
                            return self
                                .confirm_set_group_name_selection(correlation, staged_object_ids);
                        }
                        return self.confirm_add_objects(correlation, staged_object_ids);
                    }
                    if is_set_group_name {
                        // MEASURED (commands.py:15797-15810): typed text at "Select groups to name:"
                        // looks up an existing group name; unmatched prints "Not a group name."
                        return Ok(self.resolve_set_name_typed_group(correlation, trimmed));
                    }
                    let resolved = self.object_ids_by_name(trimmed);
                    if resolved.is_empty() {
                        let shown = preview_name(trimmed);
                        return Ok(self.retry_prompt(
                            correlation,
                            ErrorCodeV1::EmptyResolvedSelection,
                            FamilyFieldV1::Operands,
                            format!(
                                "{}: object name {shown:?} resolved to no objects",
                                self.operation.label()
                            ),
                        ));
                    }
                    merge_unique_ids(&mut staged_object_ids, &resolved);
                    self.last_request_id = correlation.request_id;
                    self.set_object_staging_phase(staged_object_ids, is_set_group_name);
                    Ok(self.prompt_step(correlation, None))
                }
                ParsedInputV1::Family(FamilyOptionActionV1::TargetGroup(target))
                    if is_set_group_name =>
                {
                    match target {
                        TargetGroupRefV1::ByName(name) => {
                            let trimmed = strip(&name);
                            if trimmed.is_empty() {
                                return Ok(self.retry_prompt(
                                    correlation,
                                    ErrorCodeV1::MissingTarget,
                                    FamilyFieldV1::TargetGroup,
                                    "SetGroupName: group name cannot be blank",
                                ));
                            }
                            Ok(self.resolve_set_name_typed_group(correlation, trimmed))
                        }
                        TargetGroupRefV1::ByGroupId(gid) => {
                            if !self.group_pos_by_id.contains_key(&gid) {
                                self.last_request_id = correlation.request_id;
                                self.phase = Phase::Closed;
                                let err = ErrorV1::new(
                                    ErrorCodeV1::MissingTarget,
                                    corr,
                                    FamilyFieldV1::TargetGroup,
                                    "SetGroupName: target group ID was not found",
                                    false,
                                );
                                return Ok(StepV1 {
                                    schema_version: SCHEMA_VERSION_V1,
                                    correlation,
                                    outcome: StepOutcomeV1::Refused {
                                        error: err,
                                        terminal: true,
                                    },
                                });
                            }
                            self.last_request_id = correlation.request_id;
                            self.phase = Phase::SetNameEnterNewName {
                                selected_group_ids: vec![gid],
                            };
                            Ok(self.prompt_step(correlation, None))
                        }
                        TargetGroupRefV1::ByMemberIds(ids) => {
                            let resolved = self.resolve_raw_object_ids(&ids);
                            if resolved.is_empty() {
                                self.last_request_id = correlation.request_id;
                                let diag = ErrorV1::new(
                                    ErrorCodeV1::EmptyResolvedSelection,
                                    corr,
                                    FamilyFieldV1::Operands,
                                    "selection resolved to no document objects",
                                    true,
                                );
                                return Ok(self.prompt_step(correlation, Some(diag)));
                            }
                            merge_unique_ids(&mut staged_object_ids, &resolved);
                            self.last_request_id = correlation.request_id;
                            self.set_object_staging_phase(staged_object_ids, true);
                            Ok(self.prompt_step(correlation, None))
                        }
                    }
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection) => {
                    if is_set_group_name {
                        self.confirm_set_group_name_selection(correlation, staged_object_ids)
                    } else {
                        self.confirm_add_objects(correlation, staged_object_ids)
                    }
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
                ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) | ParsedInputV1::Family(_) => {
                    self.last_request_id = correlation.request_id;
                    let diag = ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::EventValue,
                        "expected object selection, ConfirmSelection/Enter, or Cancel",
                        true,
                    );
                    Ok(self.prompt_step(correlation, Some(diag)))
                }
            }
        }

        fn set_object_staging_phase(
            &mut self,
            staged_object_ids: Vec<ObjectIdV1>,
            is_set_group_name: bool,
        ) {
            self.phase = if is_set_group_name {
                Phase::SetNameSelectGroups { staged_object_ids }
            } else {
                Phase::AddSelectObjects { staged_object_ids }
            };
        }

        fn confirm_add_objects(
            &mut self,
            correlation: CorrelationV1,
            staged_object_ids: Vec<ObjectIdV1>,
        ) -> Result<StepV1, ErrorV1> {
            self.last_request_id = correlation.request_id;
            if staged_object_ids.is_empty() {
                self.phase = Phase::Closed;
                let err = ErrorV1::new(
                    ErrorCodeV1::EmptyResolvedSelection,
                    Some(correlation),
                    FamilyFieldV1::Operands,
                    "AddToGroup: the selection resolves to no objects",
                    false,
                );
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::Refused {
                        error: err,
                        terminal: true,
                    },
                });
            }
            self.phase = Phase::AddSelectTarget { staged_object_ids };
            Ok(self.prompt_step(correlation, None))
        }

        fn confirm_set_group_name_selection(
            &mut self,
            correlation: CorrelationV1,
            staged_object_ids: Vec<ObjectIdV1>,
        ) -> Result<StepV1, ErrorV1> {
            self.last_request_id = correlation.request_id;
            if staged_object_ids.is_empty() {
                self.phase = Phase::Closed;
                let err = ErrorV1::new(
                    ErrorCodeV1::EmptyResolvedSelection,
                    Some(correlation),
                    FamilyFieldV1::Operands,
                    "SetGroupName: select grouped objects first",
                    false,
                );
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::Refused {
                        error: err,
                        terminal: true,
                    },
                });
            }
            let selected_group_ids = self.group_ids_from_objects(&staged_object_ids);
            if selected_group_ids.is_empty() {
                self.phase = Phase::Closed;
                let err = ErrorV1::new(
                    ErrorCodeV1::EmptyResolvedSelection,
                    Some(correlation),
                    FamilyFieldV1::Operands,
                    "SetGroupName: the selection is not in a group",
                    false,
                );
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::Refused {
                        error: err,
                        terminal: true,
                    },
                });
            }
            self.phase = Phase::SetNameEnterNewName { selected_group_ids };
            Ok(self.prompt_step(correlation, None))
        }

        fn feed_add_target(
            &mut self,
            correlation: CorrelationV1,
            staged_object_ids: Vec<ObjectIdV1>,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
            let target = match parsed {
                ParsedInputV1::Text(raw) => {
                    let trimmed = strip(&raw);
                    if trimmed.is_empty() {
                        self.last_request_id = correlation.request_id;
                        let diag = ErrorV1::new(
                            ErrorCodeV1::MissingTarget,
                            corr,
                            FamilyFieldV1::TargetGroup,
                            "AddToGroup: group name or member cannot be blank",
                            true,
                        );
                        return Ok(self.prompt_step(correlation, Some(diag)));
                    }
                    TargetGroupRefV1::ByName(trimmed.to_owned())
                }
                ParsedInputV1::Family(FamilyOptionActionV1::TargetGroup(t)) => t,
                ParsedInputV1::Select(operands) => {
                    let batch_revs = self.check_operand_revisions(&operands, corr)?;
                    let ids = resolve_operand_object_ids(&operands, &self.object_pos_by_id);
                    if ids.is_empty() {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        let err = ErrorV1::new(
                            ErrorCodeV1::MissingTarget,
                            corr,
                            FamilyFieldV1::TargetGroup,
                            "AddToGroup: selected target resolves to no document objects",
                            false,
                        );
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Refused {
                                error: err,
                                terminal: true,
                            },
                        });
                    }
                    self.record_operand_revisions(batch_revs);
                    TargetGroupRefV1::ByMemberIds(ids)
                }
                ParsedInputV1::Family(FamilyOptionActionV1::ObjectSelection(ids)) => {
                    let resolved = self.resolve_raw_object_ids(&ids);
                    if resolved.is_empty() {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        let err = ErrorV1::new(
                            ErrorCodeV1::MissingTarget,
                            corr,
                            FamilyFieldV1::TargetGroup,
                            "AddToGroup: selected target resolves to no document objects",
                            false,
                        );
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Refused {
                                error: err,
                                terminal: true,
                            },
                        });
                    }
                    TargetGroupRefV1::ByMemberIds(resolved)
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Point(_)
                | ParsedInputV1::Scalar(_)
                | ParsedInputV1::Family(_) => {
                    self.last_request_id = correlation.request_id;
                    let diag = ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::TargetGroup,
                        "AddToGroup: select a group member or type a group name",
                        true,
                    );
                    return Ok(self.prompt_step(correlation, Some(diag)));
                }
                ParsedInputV1::Cancel => {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    });
                }
            };

            let (resolved_target, target_name) = match target {
                TargetGroupRefV1::ByName(name) => {
                    let trimmed = strip(&name);
                    if trimmed.is_empty() {
                        self.last_request_id = correlation.request_id;
                        let diag = ErrorV1::new(
                            ErrorCodeV1::MissingTarget,
                            corr,
                            FamilyFieldV1::TargetGroup,
                            "AddToGroup: group name cannot be blank",
                            true,
                        );
                        return Ok(self.prompt_step(correlation, Some(diag)));
                    }
                    let matches = self.group_indices_by_name(trimmed);
                    if matches.len() > 1 {
                        let shown = preview_name(trimmed);
                        return Ok(self.close_refused(
                            correlation,
                            ErrorCodeV1::AmbiguousGroupName,
                            FamilyFieldV1::TargetGroup,
                            format!(
                                "AddToGroup: group name {shown:?} is ambiguous ({} matches)",
                                matches.len()
                            ),
                        ));
                    }
                    if let Some(group) = matches.first().and_then(|&pos| self.groups.get(pos)) {
                        (
                            AddTargetResolution::ExistingGroup(group.id),
                            group.name.clone(),
                        )
                    } else {
                        let by_obj_name = self.object_ids_by_name(trimmed);
                        if !by_obj_name.is_empty() {
                            match self.resolve_single_group_from_objects(&by_obj_name) {
                                Ok(gid) => (
                                    AddTargetResolution::ExistingGroup(gid),
                                    self.group_name_by_id(gid).unwrap_or_default(),
                                ),
                                Err((code, field, msg)) => {
                                    self.last_request_id = correlation.request_id;
                                    self.phase = Phase::Closed;
                                    let err = ErrorV1::new(code, corr, field, msg, false);
                                    return Ok(StepV1 {
                                        schema_version: SCHEMA_VERSION_V1,
                                        correlation,
                                        outcome: StepOutcomeV1::Refused {
                                            error: err,
                                            terminal: true,
                                        },
                                    });
                                }
                            }
                        } else {
                            (
                                AddTargetResolution::NewGroup {
                                    name: trimmed.to_owned(),
                                },
                                trimmed.to_owned(),
                            )
                        }
                    }
                }
                TargetGroupRefV1::ByGroupId(gid) => {
                    if !self.group_pos_by_id.contains_key(&gid) {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        let err = ErrorV1::new(
                            ErrorCodeV1::MissingTarget,
                            corr,
                            FamilyFieldV1::TargetGroup,
                            "AddToGroup: target group ID was not found",
                            false,
                        );
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Refused {
                                error: err,
                                terminal: true,
                            },
                        });
                    }
                    let name = self.group_name_by_id(gid).unwrap_or_default();
                    (AddTargetResolution::ExistingGroup(gid), name)
                }
                TargetGroupRefV1::ByMemberIds(ids) => {
                    let resolved = self.resolve_raw_object_ids(&ids);
                    if resolved.is_empty() {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        let err = ErrorV1::new(
                            ErrorCodeV1::MissingTarget,
                            corr,
                            FamilyFieldV1::TargetGroup,
                            "AddToGroup: selected target resolves to no objects",
                            false,
                        );
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Refused {
                                error: err,
                                terminal: true,
                            },
                        });
                    }
                    match self.resolve_single_group_from_objects(&resolved) {
                        Ok(gid) => (
                            AddTargetResolution::ExistingGroup(gid),
                            self.group_name_by_id(gid).unwrap_or_default(),
                        ),
                        Err((code, field, msg)) => {
                            self.last_request_id = correlation.request_id;
                            self.phase = Phase::Closed;
                            let err = ErrorV1::new(code, corr, field, msg, false);
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::Refused {
                                    error: err,
                                    terminal: true,
                                },
                            });
                        }
                    }
                }
            };

            // Pre-check projected plan budget before advancing into AwaitService so callers
            // can still edit or reduce the selection on LimitExceeded.
            let target_group_ids = match &resolved_target {
                AddTargetResolution::ExistingGroup(gid) => {
                    let add_count = staged_object_ids
                        .iter()
                        .filter(|oid| {
                            self.object_by_id(**oid)
                                .is_some_and(|obj| !obj.memberships.contains(gid))
                        })
                        .count();
                    let projected = add_count.checked_mul(2).ok_or_else(|| {
                        ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Plan,
                            "projected plan record count overflowed",
                            false,
                        )
                    })?;
                    if projected > MAX_TOTAL_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Plan,
                            format!(
                                "projected AddToGroup plan records {projected} exceeds MAX_TOTAL_RECORDS ({MAX_TOTAL_RECORDS})"
                            ),
                            false,
                        ));
                    }
                    vec![*gid]
                }
                AddTargetResolution::NewGroup { .. } => {
                    let projected = staged_object_ids
                        .len()
                        .checked_mul(2)
                        .and_then(|n| n.checked_add(1))
                        .ok_or_else(|| {
                            ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::Plan,
                                "projected plan record count overflowed",
                                false,
                            )
                        })?;
                    if projected > MAX_TOTAL_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Plan,
                            format!(
                                "projected AddToGroup new-group plan records {projected} exceeds MAX_TOTAL_RECORDS ({MAX_TOTAL_RECORDS})"
                            ),
                            false,
                        ));
                    }
                    Vec::new()
                }
            };

            let request = self.build_resolve_group_target_request(
                corr,
                target_name,
                target_group_ids,
                &staged_object_ids,
            )?;
            self.last_request_id = correlation.request_id;
            self.phase = Phase::AwaitService(PendingServiceKind::AddToGroup {
                ordered_object_ids: staged_object_ids,
                target: resolved_target,
                request: request.clone(),
            });
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitService { request },
            })
        }

        fn feed_remove_group_target(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
            let target_group_id = match parsed {
                ParsedInputV1::Text(raw) => {
                    let trimmed = strip(&raw);
                    if trimmed.is_empty() {
                        self.last_request_id = correlation.request_id;
                        let diag = ErrorV1::new(
                            ErrorCodeV1::MissingTarget,
                            corr,
                            FamilyFieldV1::TargetGroup,
                            "RemoveFromGroup: group name cannot be blank",
                            true,
                        );
                        return Ok(self.prompt_step(correlation, Some(diag)));
                    }
                    match self.resolve_existing_group_by_name_or_member(trimmed) {
                        Ok(gid) => gid,
                        Err((code, field, msg)) => {
                            self.last_request_id = correlation.request_id;
                            self.phase = Phase::Closed;
                            let err = ErrorV1::new(code, corr, field, msg, false);
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::Refused {
                                    error: err,
                                    terminal: true,
                                },
                            });
                        }
                    }
                }
                ParsedInputV1::Family(FamilyOptionActionV1::TargetGroup(target)) => match target {
                    TargetGroupRefV1::ByName(name) => {
                        let trimmed = strip(&name);
                        if trimmed.is_empty() {
                            self.last_request_id = correlation.request_id;
                            let diag = ErrorV1::new(
                                ErrorCodeV1::MissingTarget,
                                corr,
                                FamilyFieldV1::TargetGroup,
                                "RemoveFromGroup: group name cannot be blank",
                                true,
                            );
                            return Ok(self.prompt_step(correlation, Some(diag)));
                        }
                        match self.resolve_existing_group_by_name_or_member(trimmed) {
                            Ok(gid) => gid,
                            Err((code, field, msg)) => {
                                self.last_request_id = correlation.request_id;
                                self.phase = Phase::Closed;
                                let err = ErrorV1::new(code, corr, field, msg, false);
                                return Ok(StepV1 {
                                    schema_version: SCHEMA_VERSION_V1,
                                    correlation,
                                    outcome: StepOutcomeV1::Refused {
                                        error: err,
                                        terminal: true,
                                    },
                                });
                            }
                        }
                    }
                    TargetGroupRefV1::ByGroupId(gid) => {
                        if !self.group_pos_by_id.contains_key(&gid) {
                            self.last_request_id = correlation.request_id;
                            self.phase = Phase::Closed;
                            let err = ErrorV1::new(
                                ErrorCodeV1::MissingTarget,
                                corr,
                                FamilyFieldV1::TargetGroup,
                                "RemoveFromGroup: target group ID was not found",
                                false,
                            );
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::Refused {
                                    error: err,
                                    terminal: true,
                                },
                            });
                        }
                        gid
                    }
                    TargetGroupRefV1::ByMemberIds(ids) => {
                        let resolved = self.resolve_raw_object_ids(&ids);
                        if resolved.is_empty() {
                            self.last_request_id = correlation.request_id;
                            self.phase = Phase::Closed;
                            let err = ErrorV1::new(
                                ErrorCodeV1::MissingTarget,
                                corr,
                                FamilyFieldV1::TargetGroup,
                                "RemoveFromGroup: target object was not found",
                                false,
                            );
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::Refused {
                                    error: err,
                                    terminal: true,
                                },
                            });
                        }
                        match self.resolve_single_group_from_objects(&resolved) {
                            Ok(gid) => gid,
                            Err((code, field, msg)) => {
                                self.last_request_id = correlation.request_id;
                                self.phase = Phase::Closed;
                                let err = ErrorV1::new(code, corr, field, msg, false);
                                return Ok(StepV1 {
                                    schema_version: SCHEMA_VERSION_V1,
                                    correlation,
                                    outcome: StepOutcomeV1::Refused {
                                        error: err,
                                        terminal: true,
                                    },
                                });
                            }
                        }
                    }
                },
                ParsedInputV1::Select(operands) => {
                    let batch_revs = self.check_operand_revisions(&operands, corr)?;
                    let resolved = resolve_operand_object_ids(&operands, &self.object_pos_by_id);
                    if resolved.is_empty() {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        let err = ErrorV1::new(
                            ErrorCodeV1::MissingTarget,
                            corr,
                            FamilyFieldV1::TargetGroup,
                            "RemoveFromGroup: target object was not found",
                            false,
                        );
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Refused {
                                error: err,
                                terminal: true,
                            },
                        });
                    }
                    match self.resolve_single_group_from_objects(&resolved) {
                        Ok(gid) => {
                            self.record_operand_revisions(batch_revs);
                            gid
                        }
                        Err((code, field, msg)) => {
                            self.last_request_id = correlation.request_id;
                            self.phase = Phase::Closed;
                            let err = ErrorV1::new(code, corr, field, msg, false);
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::Refused {
                                    error: err,
                                    terminal: true,
                                },
                            });
                        }
                    }
                }
                ParsedInputV1::Family(FamilyOptionActionV1::ObjectSelection(ids)) => {
                    let resolved = self.resolve_raw_object_ids(&ids);
                    if resolved.is_empty() {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        let err = ErrorV1::new(
                            ErrorCodeV1::MissingTarget,
                            corr,
                            FamilyFieldV1::TargetGroup,
                            "RemoveFromGroup: target object was not found",
                            false,
                        );
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Refused {
                                error: err,
                                terminal: true,
                            },
                        });
                    }
                    match self.resolve_single_group_from_objects(&resolved) {
                        Ok(gid) => gid,
                        Err((code, field, msg)) => {
                            self.last_request_id = correlation.request_id;
                            self.phase = Phase::Closed;
                            let err = ErrorV1::new(code, corr, field, msg, false);
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::Refused {
                                    error: err,
                                    terminal: true,
                                },
                            });
                        }
                    }
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Point(_)
                | ParsedInputV1::Scalar(_)
                | ParsedInputV1::Family(_) => {
                    self.last_request_id = correlation.request_id;
                    let diag = ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::TargetGroup,
                        "RemoveFromGroup: select a group member or type its group name",
                        true,
                    );
                    return Ok(self.prompt_step(correlation, Some(diag)));
                }
                ParsedInputV1::Cancel => {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    });
                }
            };

            self.last_request_id = correlation.request_id;
            self.phase = Phase::RemoveSelectObjects {
                target_group_id,
                staged_object_ids: Vec::new(),
            };
            Ok(self.prompt_step(correlation, None))
        }

        fn feed_remove_objects(
            &mut self,
            correlation: CorrelationV1,
            target_group_id: GroupIdV1,
            mut staged_object_ids: Vec<ObjectIdV1>,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
            match parsed {
                ParsedInputV1::Family(FamilyOptionActionV1::ObjectSelection(ids)) => {
                    let resolved = self.resolve_raw_object_ids(&ids);
                    if resolved.is_empty() {
                        self.last_request_id = correlation.request_id;
                        let diag = ErrorV1::new(
                            ErrorCodeV1::EmptyResolvedSelection,
                            corr,
                            FamilyFieldV1::Operands,
                            "RemoveFromGroup: selection resolved to no document objects",
                            true,
                        );
                        return Ok(self.prompt_step(correlation, Some(diag)));
                    }
                    merge_unique_ids(&mut staged_object_ids, &resolved);
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::RemoveSelectObjects {
                        target_group_id,
                        staged_object_ids,
                    };
                    Ok(self.prompt_step(correlation, None))
                }
                ParsedInputV1::Select(operands) => {
                    let batch_revs = self.check_operand_revisions(&operands, corr)?;
                    let resolved = resolve_operand_object_ids(&operands, &self.object_pos_by_id);
                    if resolved.is_empty() {
                        self.last_request_id = correlation.request_id;
                        let diag = ErrorV1::new(
                            ErrorCodeV1::EmptyResolvedSelection,
                            corr,
                            FamilyFieldV1::Operands,
                            "RemoveFromGroup: selection resolved to no document objects",
                            true,
                        );
                        return Ok(self.prompt_step(correlation, Some(diag)));
                    }
                    self.record_operand_revisions(batch_revs);
                    merge_unique_ids(&mut staged_object_ids, &resolved);
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::RemoveSelectObjects {
                        target_group_id,
                        staged_object_ids,
                    };
                    Ok(self.prompt_step(correlation, None))
                }
                ParsedInputV1::Text(raw) => {
                    let trimmed = strip(&raw);
                    if trimmed.is_empty() {
                        return self.confirm_remove_objects(
                            correlation,
                            target_group_id,
                            staged_object_ids,
                        );
                    }
                    let resolved = self.object_ids_by_name(trimmed);
                    if resolved.is_empty() {
                        let shown = preview_name(trimmed);
                        self.last_request_id = correlation.request_id;
                        let diag = ErrorV1::new(
                            ErrorCodeV1::EmptyResolvedSelection,
                            corr,
                            FamilyFieldV1::Operands,
                            format!(
                                "RemoveFromGroup: object name {shown:?} resolved to no objects"
                            ),
                            true,
                        );
                        return Ok(self.prompt_step(correlation, Some(diag)));
                    }
                    merge_unique_ids(&mut staged_object_ids, &resolved);
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::RemoveSelectObjects {
                        target_group_id,
                        staged_object_ids,
                    };
                    Ok(self.prompt_step(correlation, None))
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection) => {
                    self.confirm_remove_objects(correlation, target_group_id, staged_object_ids)
                }
                ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) | ParsedInputV1::Family(_) => {
                    self.last_request_id = correlation.request_id;
                    let diag = ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::EventValue,
                        "expected objects to remove, Copy option, ConfirmSelection/Enter, or Cancel",
                        true,
                    );
                    Ok(self.prompt_step(correlation, Some(diag)))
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

        fn confirm_remove_objects(
            &mut self,
            correlation: CorrelationV1,
            target_group_id: GroupIdV1,
            staged_object_ids: Vec<ObjectIdV1>,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
            if staged_object_ids.is_empty() {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Closed;
                let err = ErrorV1::new(
                    ErrorCodeV1::EmptyResolvedSelection,
                    corr,
                    FamilyFieldV1::Operands,
                    "RemoveFromGroup: the selection resolves to no objects",
                    false,
                );
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::Refused {
                        error: err,
                        terminal: true,
                    },
                });
            }
            let to_remove: Vec<ObjectIdV1> = staged_object_ids
                .into_iter()
                .filter(|oid| {
                    self.object_by_id(*oid)
                        .is_some_and(|obj| obj.memberships.contains(&target_group_id))
                })
                .collect();
            if to_remove.is_empty() {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Closed;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::NoChange {
                        reason: FamilyNoChangeV1::NoMembersInTargetGroup {
                            message: "RemoveFromGroup: no selected objects are in the group"
                                .to_owned(),
                        },
                    },
                });
            }

            let target_name = self.group_name_by_id(target_group_id).unwrap_or_default();
            let projected_plan_records = to_remove.len().checked_mul(2).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "projected plan record count overflowed",
                    false,
                )
            })?;
            if projected_plan_records > MAX_TOTAL_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    format!(
                        "projected RemoveFromGroup plan records {projected_plan_records} exceeds MAX_TOTAL_RECORDS ({MAX_TOTAL_RECORDS})"
                    ),
                    false,
                ));
            }
            let request = self.build_resolve_group_target_request(
                corr,
                target_name,
                vec![target_group_id],
                &to_remove,
            )?;
            self.last_request_id = correlation.request_id;
            self.phase = Phase::AwaitService(PendingServiceKind::RemoveFromGroup {
                target_group_id,
                ordered_object_ids: to_remove,
                copy: self.copy,
                request: request.clone(),
            });
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitService { request },
            })
        }

        fn feed_set_name_new_name(
            &mut self,
            correlation: CorrelationV1,
            selected_group_ids: Vec<GroupIdV1>,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
            let raw = match parsed {
                ParsedInputV1::Family(FamilyOptionActionV1::NewGroupName(name))
                | ParsedInputV1::Text(name) => name,
                ParsedInputV1::Enter => String::new(),
                ParsedInputV1::Cancel => {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    });
                }
                ParsedInputV1::Point(_)
                | ParsedInputV1::Scalar(_)
                | ParsedInputV1::Select(_)
                | ParsedInputV1::Family(_) => {
                    self.last_request_id = correlation.request_id;
                    let diag = ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::NewGroupName,
                        "SetGroupName: type a non-blank new group name",
                        true,
                    );
                    return Ok(self.prompt_step(correlation, Some(diag)));
                }
            };

            let new_name = strip(&raw).to_owned();
            if new_name.is_empty() {
                self.last_request_id = correlation.request_id;
                let diag = ErrorV1::new(
                    ErrorCodeV1::MissingTarget,
                    corr,
                    FamilyFieldV1::NewGroupName,
                    "SetGroupName: the group name cannot be blank",
                    true,
                );
                return Ok(self.prompt_step(correlation, Some(diag)));
            }

            let matches = self.group_indices_by_name(&new_name);
            if matches.len() > 1 {
                let shown = preview_name(&new_name);
                return Ok(self.close_refused(
                    correlation,
                    ErrorCodeV1::AmbiguousGroupName,
                    FamilyFieldV1::NewGroupName,
                    format!(
                        "SetGroupName: group name {shown:?} is ambiguous ({} matches)",
                        matches.len()
                    ),
                ));
            }

            let selected_set: BTreeSet<GroupIdV1> = selected_group_ids.iter().copied().collect();
            let matched_group = matches
                .first()
                .and_then(|&pos| self.groups.get(pos))
                .cloned();
            if let Some(existing) = &matched_group {
                if !selected_set.contains(&existing.id) {
                    let shown = preview_name(&new_name);
                    return Ok(self.close_refused(
                        correlation,
                        ErrorCodeV1::NameCollision,
                        FamilyFieldV1::NewGroupName,
                        format!("SetGroupName: group name {shown:?} already exists"),
                    ));
                }
            }

            // Prefer an already-named selected row as survivor; otherwise pick the lowest
            // selected group index (with snapshot order as deterministic tie-breaker).
            let survivor_id = if let Some(existing) = &matched_group {
                existing.id
            } else {
                match self.lowest_index_group_id(&selected_group_ids) {
                    Some(id) => id,
                    None => {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        let err = ErrorV1::new(
                            ErrorCodeV1::MissingTarget,
                            corr,
                            FamilyFieldV1::Groups,
                            "SetGroupName: selected group ID was not found in group table",
                            false,
                        );
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Refused {
                                error: err,
                                terminal: true,
                            },
                        });
                    }
                }
            };

            if selected_group_ids.len() == 1
                && self
                    .group_name_by_id(survivor_id)
                    .is_some_and(|n| n == new_name)
            {
                let shown = preview_name(&new_name);
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Closed;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::NoChange {
                        reason: FamilyNoChangeV1::AlreadyNamed {
                            message: format!("SetGroupName: group is already named {shown:?}"),
                        },
                    },
                });
            }

            // Collect EVERY member of EVERY selected group, including non-selected members,
            // and pre-check the projected plan budget before entering AwaitService.
            let mut complete_member_ids = Vec::new();
            let mut projected_edges = usize::from(
                self.group_name_by_id(survivor_id)
                    .is_some_and(|old| old != new_name),
            );
            for obj in &self.objects {
                if !obj.memberships.iter().any(|gid| selected_set.contains(gid)) {
                    continue;
                }
                complete_member_ids.push(obj.id);
                let mut seen_remove = BTreeSet::new();
                let mut has_survivor = false;
                for &gid in &obj.memberships {
                    if gid == survivor_id {
                        has_survivor = true;
                    } else if selected_set.contains(&gid) && seen_remove.insert(gid) {
                        projected_edges = projected_edges.checked_add(1).ok_or_else(|| {
                            ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::Plan,
                                "projected SetGroupName plan records overflowed",
                                false,
                            )
                        })?;
                    }
                }
                if !has_survivor {
                    projected_edges = projected_edges.checked_add(1).ok_or_else(|| {
                        ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Plan,
                            "projected SetGroupName plan records overflowed",
                            false,
                        )
                    })?;
                }
            }
            let projected_total = complete_member_ids
                .len()
                .checked_add(projected_edges)
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Plan,
                        "projected SetGroupName plan records overflowed",
                        false,
                    )
                })?;
            if projected_total > MAX_TOTAL_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    format!(
                        "projected SetGroupName plan records {projected_total} exceeds MAX_TOTAL_RECORDS ({MAX_TOTAL_RECORDS})"
                    ),
                    false,
                ));
            }

            let request = self.build_resolve_group_target_request(
                corr,
                new_name.clone(),
                selected_group_ids.clone(),
                &complete_member_ids,
            )?;
            self.last_request_id = correlation.request_id;
            self.phase = Phase::AwaitService(PendingServiceKind::SetGroupName {
                selected_group_ids,
                survivor_id,
                new_name,
                request: request.clone(),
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
            let corr = Some(correlation);
            let pending = match &self.phase {
                Phase::AwaitService(pending) => pending.clone(),
                Phase::AddSelectObjects { .. }
                | Phase::AddSelectTarget { .. }
                | Phase::RemoveSelectGroup
                | Phase::RemoveSelectObjects { .. }
                | Phase::SetNameSelectGroups { .. }
                | Phase::SetNameEnterNewName { .. } => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnexpectedService,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "received unsolicited service reply while no service request is pending",
                        false,
                    ));
                }
                Phase::Closed => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::AlreadyComplete,
                        corr,
                        FamilyFieldV1::Session,
                        "session is already complete",
                        false,
                    ));
                }
            };

            let expected_corr = pending.request().correlation;
            if reply.correlation.base_revision != expected_corr.base_revision {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    corr,
                    FamilyFieldV1::ServiceReply,
                    format!(
                        "service reply base_revision {} does not match pending revision {}",
                        reply.correlation.base_revision, expected_corr.base_revision
                    ),
                    false,
                ));
            }
            if reply.correlation != expected_corr {
                return Err(ErrorV1::new(
                    ErrorCodeV1::ReplyMismatch,
                    corr,
                    FamilyFieldV1::ServiceReply,
                    "service reply correlation does not match the pending ResolveGroupTarget request",
                    false,
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal { error } => {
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
                FamilyServiceResultV1::GroupTargetResolved { group_ids } => {
                    self.finalize_service_resolution(correlation, pending, group_ids)
                }
            }
        }

        fn finalize_service_resolution(
            &mut self,
            correlation: CorrelationV1,
            pending: PendingServiceKind,
            group_ids: Vec<GroupIdV1>,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
            match pending {
                PendingServiceKind::AddToGroup {
                    ordered_object_ids,
                    target,
                    ..
                } => match target {
                    AddTargetResolution::ExistingGroup(expected_gid) => {
                        if group_ids.as_slice() != [expected_gid] {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::ReplyMismatch,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                "resolved group_ids do not match expected existing target group",
                                false,
                            ));
                        }
                        let mut membership_adds = Vec::new();
                        let mut added_object_ids = Vec::new();
                        for oid in &ordered_object_ids {
                            if let Some(obj) = self.object_by_id(*oid) {
                                if !obj.memberships.contains(&expected_gid) {
                                    membership_adds.push(MembershipV1 {
                                        object_id: obj.id,
                                        group_id: expected_gid,
                                    });
                                    added_object_ids.push(obj.id);
                                }
                            }
                        }
                        if membership_adds.is_empty() {
                            self.last_request_id = correlation.request_id;
                            self.phase = Phase::Closed;
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::NoChange {
                                    reason: FamilyNoChangeV1::AlreadyInTargetGroup {
                                        message: "AddToGroup: all selected objects are already in the group".to_owned(),
                                    },
                                },
                            });
                        }
                        let expected_operands = self.operands_for_ids(&added_object_ids);
                        let plan = PlanV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            expected_operands,
                            consume_ids: Vec::new(),
                            history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                            family: FamilyPlanV1::GroupChanges {
                                group_creations: Vec::new(),
                                group_renames: Vec::new(),
                                membership_adds,
                                membership_removes: Vec::new(),
                                copy_requests: Vec::new(),
                            },
                        };
                        plan.validate()?;
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Ready { plan },
                        })
                    }
                    AddTargetResolution::NewGroup { name } => {
                        if !group_ids.is_empty() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::ReplyMismatch,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                "resolved group_ids must be empty when creating a new group",
                                false,
                            ));
                        }
                        let (token, next_token) = self.peek_local_result_token(corr)?;
                        let expected_operands = self.operands_for_ids(&ordered_object_ids);
                        let plan = PlanV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            expected_operands,
                            consume_ids: Vec::new(),
                            history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                            family: FamilyPlanV1::GroupChanges {
                                group_creations: vec![NewGroupV1 {
                                    local_result_token: token,
                                    name,
                                    members: ordered_object_ids,
                                }],
                                group_renames: Vec::new(),
                                membership_adds: Vec::new(),
                                membership_removes: Vec::new(),
                                copy_requests: Vec::new(),
                            },
                        };
                        plan.validate()?;
                        self.next_local_result_token = next_token;
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Ready { plan },
                        })
                    }
                },
                PendingServiceKind::RemoveFromGroup {
                    target_group_id,
                    ordered_object_ids,
                    copy,
                    ..
                } => {
                    if group_ids.as_slice() != [target_group_id] {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            corr,
                            FamilyFieldV1::ServiceReply,
                            "resolved group_ids do not match target group for RemoveFromGroup",
                            false,
                        ));
                    }
                    let (membership_removes, copy_requests) = if copy {
                        let copies = ordered_object_ids
                            .iter()
                            .map(|&source_id| UngroupedCopyV1 {
                                source_id,
                                excluded_group_id: target_group_id,
                            })
                            .collect();
                        (Vec::new(), copies)
                    } else {
                        let removes = ordered_object_ids
                            .iter()
                            .map(|&object_id| MembershipV1 {
                                object_id,
                                group_id: target_group_id,
                            })
                            .collect();
                        (removes, Vec::new())
                    };
                    let expected_operands = self.operands_for_ids(&ordered_object_ids);
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands,
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::GroupChanges {
                            group_creations: Vec::new(),
                            group_renames: Vec::new(),
                            membership_adds: Vec::new(),
                            membership_removes,
                            copy_requests,
                        },
                    };
                    plan.validate()?;
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Ready { plan },
                    })
                }
                PendingServiceKind::SetGroupName {
                    selected_group_ids,
                    survivor_id,
                    new_name,
                    ..
                } => {
                    let expected_set: BTreeSet<GroupIdV1> =
                        selected_group_ids.iter().copied().collect();
                    let mut reply_set = BTreeSet::new();
                    for &gid in &group_ids {
                        if !reply_set.insert(gid) {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::ReplyMismatch,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                "resolved group_ids must not contain duplicates",
                                false,
                            ));
                        }
                    }
                    if reply_set != expected_set {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            corr,
                            FamilyFieldV1::ServiceReply,
                            "resolved group_ids do not match selected groups for SetGroupName",
                            false,
                        ));
                    }

                    let survivor_old_name = self.group_name_by_id(survivor_id).unwrap_or_default();
                    let group_renames = if survivor_old_name != new_name {
                        vec![GroupRenameV1 {
                            id: survivor_id,
                            expected_old_name: survivor_old_name,
                            new_name,
                        }]
                    } else {
                        Vec::new()
                    };

                    let mut membership_adds = Vec::new();
                    let mut membership_removes = Vec::new();
                    let mut affected_object_ids = Vec::new();
                    for obj in &self.objects {
                        if !obj.memberships.iter().any(|gid| expected_set.contains(gid)) {
                            continue;
                        }
                        affected_object_ids.push(obj.id);
                        let mut seen_remove = BTreeSet::new();
                        let mut has_survivor = false;
                        for &gid in &obj.memberships {
                            if gid == survivor_id {
                                has_survivor = true;
                            } else if expected_set.contains(&gid) && seen_remove.insert(gid) {
                                membership_removes.push(MembershipV1 {
                                    object_id: obj.id,
                                    group_id: gid,
                                });
                            }
                        }
                        if !has_survivor {
                            membership_adds.push(MembershipV1 {
                                object_id: obj.id,
                                group_id: survivor_id,
                            });
                        }
                    }

                    let expected_operands = self.operands_for_ids(&affected_object_ids);
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands,
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::GroupChanges {
                            group_creations: Vec::new(),
                            group_renames,
                            membership_adds,
                            membership_removes,
                            copy_requests: Vec::new(),
                        },
                    };
                    plan.validate()?;
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Ready { plan },
                    })
                }
            }
        }

        fn build_resolve_group_target_request(
            &mut self,
            corr: Option<CorrelationV1>,
            target_name: String,
            target_group_ids: Vec<GroupIdV1>,
            ordered_object_ids: &[ObjectIdV1],
        ) -> Result<ServiceRequestV1, ErrorV1> {
            let mut records = 0usize;
            add_record_count(
                &mut records,
                ordered_object_ids.len(),
                corr,
                FamilyFieldV1::Operands,
            )?;
            add_record_count(
                &mut records,
                target_group_ids.len(),
                corr,
                FamilyFieldV1::TargetGroup,
            )?;
            add_record_count(&mut records, self.groups.len(), corr, FamilyFieldV1::Groups)?;

            let mut payload_bytes = 0usize;
            validate_text_field(
                &target_name,
                &mut payload_bytes,
                corr,
                FamilyFieldV1::TargetGroup,
            )?;
            for group in &self.groups {
                validate_text_field(&group.name, &mut payload_bytes, corr, FamilyFieldV1::Groups)?;
            }

            let service_request_id = self.next_service_request_id;
            let next_id = service_request_id.checked_add(1).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::ServiceReply,
                    "service_request_id counter overflow",
                    false,
                )
            })?;
            self.next_service_request_id = next_id;
            Ok(ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.document_revision,
                    kind: FamilyServiceKindV1::ResolveGroupTarget,
                },
                request: FamilyServiceRequestV1::ResolveGroupTarget {
                    target_name,
                    target_group_ids,
                    ordered_object_ids: ordered_object_ids.to_vec(),
                    group_facts: self.groups.clone(),
                },
            })
        }

        fn peek_local_result_token(
            &self,
            corr: Option<CorrelationV1>,
        ) -> Result<(u64, u64), ErrorV1> {
            let token = self.next_local_result_token;
            let next = token.checked_add(1).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "local_result_token counter overflow",
                    false,
                )
            })?;
            Ok((token, next))
        }

        fn allocate_local_result_token(
            &mut self,
            corr: Option<CorrelationV1>,
        ) -> Result<u64, ErrorV1> {
            let (token, next) = self.peek_local_result_token(corr)?;
            self.next_local_result_token = next;
            Ok(token)
        }

        fn prompt_step(&self, correlation: CorrelationV1, diagnostic: Option<ErrorV1>) -> StepV1 {
            let (prompt, actions) = match &self.phase {
                Phase::AddSelectObjects { staged_object_ids } => (
                    FamilyPromptV1::SelectObjectsToAdd {
                        text: "Select objects to add to group:".to_owned(),
                        staged_ids: staged_object_ids.clone(),
                    },
                    vec![ActionV1::ConfirmSelection, ActionV1::Cancel],
                ),
                Phase::AddSelectTarget { staged_object_ids } => (
                    FamilyPromptV1::SelectTargetGroupForAdd {
                        text: "Select group:".to_owned(),
                        staged_object_ids: staged_object_ids.clone(),
                    },
                    vec![ActionV1::Cancel],
                ),
                Phase::RemoveSelectGroup => (
                    FamilyPromptV1::SelectGroupForRemove {
                        text: "Select group or type its name:".to_owned(),
                        copy: self.copy,
                    },
                    vec![ActionV1::ToggleCopy, ActionV1::Cancel],
                ),
                Phase::RemoveSelectObjects {
                    target_group_id,
                    staged_object_ids,
                } => (
                    FamilyPromptV1::SelectObjectsToRemove {
                        text: "Select objects to remove from group:".to_owned(),
                        target_group_id: *target_group_id,
                        copy: self.copy,
                        staged_ids: staged_object_ids.clone(),
                    },
                    vec![
                        ActionV1::ConfirmSelection,
                        ActionV1::ToggleCopy,
                        ActionV1::Cancel,
                    ],
                ),
                Phase::SetNameSelectGroups { staged_object_ids } => (
                    FamilyPromptV1::SelectGroupsToName {
                        text: "Select groups to name:".to_owned(),
                        staged_object_ids: staged_object_ids.clone(),
                    },
                    vec![ActionV1::ConfirmSelection, ActionV1::Cancel],
                ),
                Phase::SetNameEnterNewName { selected_group_ids } => (
                    FamilyPromptV1::EnterNewGroupName {
                        text: "New group name:".to_owned(),
                        selected_group_ids: selected_group_ids.clone(),
                    },
                    vec![ActionV1::Cancel],
                ),
                Phase::AwaitService(_) | Phase::Closed => (
                    FamilyPromptV1::SelectObjectsToAdd {
                        text: String::new(),
                        staged_ids: Vec::new(),
                    },
                    Vec::new(),
                ),
            };
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt,
                    diagnostic,
                    actions,
                },
            }
        }

        fn object_by_id(&self, id: ObjectIdV1) -> Option<&ObjectFactV1> {
            self.object_pos_by_id
                .get(&id)
                .and_then(|&pos| self.objects.get(pos))
        }

        fn group_name_by_id(&self, id: GroupIdV1) -> Option<String> {
            self.group_pos_by_id
                .get(&id)
                .and_then(|&pos| self.groups.get(pos))
                .map(|g| g.name.clone())
        }

        fn group_indices_by_name(&self, name: &str) -> Vec<usize> {
            self.groups
                .iter()
                .enumerate()
                .filter_map(|(idx, g)| (g.name == name).then_some(idx))
                .collect()
        }

        fn next_auto_group_name(&self) -> String {
            let existing: BTreeSet<&str> = self.groups.iter().map(|g| g.name.as_str()).collect();
            let mut n = 0usize;
            loop {
                let candidate = format!("Group{n}");
                if !existing.contains(candidate.as_str()) {
                    return candidate;
                }
                n += 1;
            }
        }

        fn object_ids_by_name(&self, name: &str) -> Vec<ObjectIdV1> {
            let target = name.to_lowercase();
            self.objects
                .iter()
                .filter(|obj| obj.name.to_lowercase() == target)
                .map(|obj| obj.id)
                .collect()
        }

        fn resolve_raw_object_ids(&self, ids: &[ObjectIdV1]) -> Vec<ObjectIdV1> {
            let mut out = Vec::new();
            let mut seen = BTreeSet::new();
            for &id in ids {
                if self.object_pos_by_id.contains_key(&id) && seen.insert(id) {
                    out.push(id);
                }
            }
            out
        }

        fn resolve_single_group_from_objects(
            &self,
            object_ids: &[ObjectIdV1],
        ) -> Result<GroupIdV1, (ErrorCodeV1, FamilyFieldV1, String)> {
            let mut memberships = BTreeSet::new();
            for &oid in object_ids {
                if let Some(obj) = self.object_by_id(oid) {
                    memberships.extend(obj.memberships.iter().copied());
                }
            }
            if memberships.is_empty() {
                return Err((
                    ErrorCodeV1::MissingTarget,
                    FamilyFieldV1::TargetGroup,
                    format!("{}: selection is not in a group", self.operation.label()),
                ));
            }
            if memberships.len() > 1 {
                return Err((
                    ErrorCodeV1::AmbiguousGroupName,
                    FamilyFieldV1::TargetGroup,
                    format!(
                        "{}: selection belongs to {} groups -- specify the group name",
                        self.operation.label(),
                        memberships.len()
                    ),
                ));
            }
            memberships.into_iter().next().ok_or((
                ErrorCodeV1::MissingTarget,
                FamilyFieldV1::TargetGroup,
                "target group not found".to_owned(),
            ))
        }

        fn resolve_existing_group_by_name_or_member(
            &self,
            target: &str,
        ) -> Result<GroupIdV1, (ErrorCodeV1, FamilyFieldV1, String)> {
            let matches = self.group_indices_by_name(target);
            if matches.len() > 1 {
                let shown = preview_name(target);
                return Err((
                    ErrorCodeV1::AmbiguousGroupName,
                    FamilyFieldV1::TargetGroup,
                    format!(
                        "{}: group name {shown:?} is ambiguous ({} matches)",
                        self.operation.label(),
                        matches.len()
                    ),
                ));
            }
            if let Some(group) = matches.first().and_then(|&pos| self.groups.get(pos)) {
                return Ok(group.id);
            }
            let by_obj_name = self.object_ids_by_name(target);
            if by_obj_name.is_empty() {
                let shown = preview_name(target);
                return Err((
                    ErrorCodeV1::MissingTarget,
                    FamilyFieldV1::TargetGroup,
                    format!("{}: group {shown:?} was not found", self.operation.label()),
                ));
            }
            self.resolve_single_group_from_objects(&by_obj_name)
        }

        fn group_ids_from_objects(&self, object_ids: &[ObjectIdV1]) -> Vec<GroupIdV1> {
            let mut found = BTreeSet::new();
            for &oid in object_ids {
                if let Some(obj) = self.object_by_id(oid) {
                    found.extend(obj.memberships.iter().copied());
                }
            }
            let mut ordered: Vec<(u32, usize, GroupIdV1)> = found
                .into_iter()
                .map(|gid| {
                    if let Some(&pos) = self.group_pos_by_id.get(&gid) {
                        let idx = self.groups.get(pos).map_or(u32::MAX, |g| g.index);
                        (idx, pos, gid)
                    } else {
                        (u32::MAX, usize::MAX, gid)
                    }
                })
                .collect();
            ordered.sort_unstable();
            ordered.into_iter().map(|(_, _, gid)| gid).collect()
        }

        fn lowest_index_group_id(&self, group_ids: &[GroupIdV1]) -> Option<GroupIdV1> {
            group_ids
                .iter()
                .filter_map(|&gid| {
                    self.group_pos_by_id
                        .get(&gid)
                        .and_then(|&pos| self.groups.get(pos).map(|g| (g.index, pos, gid)))
                })
                .min()
                .map(|(_, _, gid)| gid)
        }

        fn connected_group_component(&self, seeds: BTreeSet<GroupIdV1>) -> BTreeSet<GroupIdV1> {
            let mut objects_by_group: BTreeMap<GroupIdV1, Vec<usize>> = BTreeMap::new();
            for (obj_idx, obj) in self.objects.iter().enumerate() {
                for &gid in &obj.memberships {
                    objects_by_group.entry(gid).or_default().push(obj_idx);
                }
            }
            let mut active = seeds;
            let mut queue: VecDeque<GroupIdV1> = active.iter().copied().collect();
            while let Some(gid) = queue.pop_front() {
                if let Some(member_indices) = objects_by_group.get(&gid) {
                    for &obj_idx in member_indices {
                        if let Some(obj) = self.objects.get(obj_idx) {
                            for &next_gid in &obj.memberships {
                                if active.insert(next_gid) {
                                    queue.push_back(next_gid);
                                }
                            }
                        }
                    }
                }
            }
            active
        }

        fn operands_for_ids(&self, ids: &[ObjectIdV1]) -> Vec<OperandRefV1> {
            ids.iter()
                .map(|&object_id| OperandRefV1 {
                    object_id,
                    revision: self
                        .operand_revisions
                        .get(&object_id)
                        .copied()
                        .unwrap_or(self.document_revision),
                    component: None,
                })
                .collect()
        }

        fn check_operand_revisions(
            &self,
            operands: &[OperandRefV1],
            corr: Option<CorrelationV1>,
        ) -> Result<BTreeMap<ObjectIdV1, u64>, ErrorV1> {
            let mut batch = BTreeMap::new();
            for op in operands {
                if let Some(&prev) = batch.get(&op.object_id) {
                    if prev != op.revision {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::Operands,
                            "conflicting revisions for the same object ID in Select operands",
                            false,
                        ));
                    }
                } else if let Some(&existing) = self.operand_revisions.get(&op.object_id) {
                    if existing != op.revision {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::Operands,
                            "Select operand revision conflicts with previously recorded revision",
                            false,
                        ));
                    }
                    batch.insert(op.object_id, op.revision);
                } else {
                    batch.insert(op.object_id, op.revision);
                }
            }
            Ok(batch)
        }

        fn record_operand_revisions(&mut self, batch: BTreeMap<ObjectIdV1, u64>) {
            for (id, rev) in batch {
                if self.object_pos_by_id.contains_key(&id) {
                    self.operand_revisions.insert(id, rev);
                }
            }
        }

        /// Returns `true` when the session has reached a terminal outcome.
        pub fn is_closed(&self) -> bool {
            matches!(self.phase, Phase::Closed)
        }

        /// Session-local caller-supplied identifier.
        pub const fn session_id(&self) -> u64 {
            self.session_id
        }

        /// Bound non-nil document identifier.
        pub const fn document_id(&self) -> [u8; 16] {
            self.document_id
        }

        /// Bound document revision.
        pub const fn document_revision(&self) -> u64 {
            self.document_revision
        }

        /// Last accepted request identifier watermark.
        pub const fn last_request_id(&self) -> u64 {
            self.last_request_id
        }

        /// Currently pending service request, if any.
        pub fn pending_service_request(&self) -> Option<&ServiceRequestV1> {
            match &self.phase {
                Phase::AwaitService(pending) => Some(pending.request()),
                Phase::AddSelectObjects { .. }
                | Phase::AddSelectTarget { .. }
                | Phase::RemoveSelectGroup
                | Phase::RemoveSelectObjects { .. }
                | Phase::SetNameSelectGroups { .. }
                | Phase::SetNameEnterNewName { .. }
                | Phase::Closed => None,
            }
        }
    }

    fn refuse_terminal(
        mut session: Session,
        correlation: CorrelationV1,
        code: ErrorCodeV1,
        field: FamilyFieldV1,
        diagnostic: impl Into<String>,
    ) -> (Session, StepV1) {
        session.phase = Phase::Closed;
        let error = ErrorV1::new(code, Some(correlation), field, diagnostic, false);
        (
            session,
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::Refused {
                    error,
                    terminal: true,
                },
            },
        )
    }

    fn merge_unique_ids(dst: &mut Vec<ObjectIdV1>, additions: &[ObjectIdV1]) {
        let mut seen: BTreeSet<ObjectIdV1> = dst.iter().copied().collect();
        for &id in additions {
            if seen.insert(id) {
                dst.push(id);
            }
        }
    }

    fn resolve_operand_object_ids(
        operands: &[OperandRefV1],
        object_pos_by_id: &BTreeMap<ObjectIdV1, usize>,
    ) -> Vec<ObjectIdV1> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for op in operands {
            if object_pos_by_id.contains_key(&op.object_id) && seen.insert(op.object_id) {
                out.push(op.object_id);
            }
        }
        out
    }

    fn preview_name(name: &str) -> String {
        const MAX_PREVIEW_BYTES: usize = 256;
        if name.len() <= MAX_PREVIEW_BYTES {
            return name.to_owned();
        }
        let mut end = MAX_PREVIEW_BYTES;
        while end > 0 && !name.is_char_boundary(end) {
            end -= 1;
        }
        let prefix = name.get(..end).unwrap_or("");
        format!("{prefix}...")
    }

    struct ValidatedSnapshot {
        object_pos_by_id: BTreeMap<ObjectIdV1, usize>,
        group_pos_by_id: BTreeMap<GroupIdV1, usize>,
        operand_revisions: BTreeMap<ObjectIdV1, u64>,
    }

    fn validate_begin_snapshot(
        operands: &[OperandRefV1],
        objects: &[ObjectFactV1],
        groups: &[GroupFactV1],
        records: &mut usize,
        payload_bytes: &mut usize,
        corr: Option<CorrelationV1>,
    ) -> Result<ValidatedSnapshot, ErrorV1> {
        add_record_count(records, groups.len(), corr, FamilyFieldV1::Groups)?;
        let mut group_pos_by_id = BTreeMap::new();
        for (idx, group) in groups.iter().enumerate() {
            if group.id == NIL_ID {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Groups,
                    "group id must be non-nil",
                    false,
                ));
            }
            if group_pos_by_id.insert(group.id, idx).is_some() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Groups,
                    "duplicate group id in family.groups",
                    false,
                ));
            }
            validate_text_field(&group.name, payload_bytes, corr, FamilyFieldV1::Groups)?;
        }

        add_record_count(records, objects.len(), corr, FamilyFieldV1::Objects)?;
        let mut object_pos_by_id = BTreeMap::new();
        for (idx, obj) in objects.iter().enumerate() {
            if obj.id == NIL_ID {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Objects,
                    "object fact id must be non-nil",
                    false,
                ));
            }
            if object_pos_by_id.insert(obj.id, idx).is_some() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Objects,
                    "duplicate object id in family.objects",
                    false,
                ));
            }
            validate_text_field(&obj.name, payload_bytes, corr, FamilyFieldV1::Objects)?;
            add_record_count(records, obj.memberships.len(), corr, FamilyFieldV1::Objects)?;
            for &gid in &obj.memberships {
                if gid == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Objects,
                        "object membership group id must be non-nil",
                        false,
                    ));
                }
                if !group_pos_by_id.contains_key(&gid) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::MissingTarget,
                        corr,
                        FamilyFieldV1::Groups,
                        "object membership references a group id absent from family.groups",
                        false,
                    ));
                }
            }
        }

        let mut operand_revisions = BTreeMap::new();
        let mut seen_operand_revisions = BTreeMap::new();
        for op in operands {
            if let Some(&prev) = seen_operand_revisions.get(&op.object_id) {
                if prev != op.revision {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Operands,
                        "conflicting revisions for the same object ID in operands",
                        false,
                    ));
                }
            } else {
                seen_operand_revisions.insert(op.object_id, op.revision);
                if object_pos_by_id.contains_key(&op.object_id) {
                    operand_revisions.insert(op.object_id, op.revision);
                }
            }
        }

        Ok(ValidatedSnapshot {
            object_pos_by_id,
            group_pos_by_id,
            operand_revisions,
        })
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
                format!("total records {next} exceeds MAX_TOTAL_RECORDS ({MAX_TOTAL_RECORDS})"),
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
                    "text field length {} exceeds MAX_TEXT_FIELD_BYTES ({MAX_TEXT_FIELD_BYTES})",
                    text.len()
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
                    "aggregate payload bytes {next} exceeds MAX_AGGREGATE_PAYLOAD_BYTES ({MAX_AGGREGATE_PAYLOAD_BYTES})"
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
                if component.owner_id == NIL_ID || component.owner_id != operand.object_id {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Operands,
                        "component owner_id must be non-nil and match operand object_id",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_membership_edges(
        edges: &[MembershipV1],
        records: &mut usize,
        corr: Option<CorrelationV1>,
        duplicate_msg: &str,
    ) -> Result<(), ErrorV1> {
        add_record_count(records, edges.len(), corr, FamilyFieldV1::Plan)?;
        let mut seen = BTreeSet::new();
        for edge in edges {
            if edge.object_id == NIL_ID || edge.group_id == NIL_ID {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Plan,
                    "membership object_id and group_id must be non-nil",
                    false,
                ));
            }
            if !seen.insert((edge.object_id, edge.group_id)) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Plan,
                    duplicate_msg,
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_event_value(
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
                ParsedInputV1::Family(action) => match action {
                    FamilyOptionActionV1::ObjectSelection(ids) => {
                        add_record_count(&mut records, ids.len(), corr, FamilyFieldV1::Operands)?;
                        for &id in ids {
                            if id == NIL_ID {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::InvalidIdentity,
                                    corr,
                                    FamilyFieldV1::Operands,
                                    "selected object ID must be non-nil",
                                    false,
                                ));
                            }
                        }
                    }
                    FamilyOptionActionV1::TargetGroup(target) => match target {
                        TargetGroupRefV1::ByName(name) => {
                            validate_text_field(
                                name,
                                &mut payload_bytes,
                                corr,
                                FamilyFieldV1::TargetGroup,
                            )?;
                        }
                        TargetGroupRefV1::ByGroupId(gid) => {
                            if *gid == NIL_ID {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::InvalidIdentity,
                                    corr,
                                    FamilyFieldV1::TargetGroup,
                                    "target group ID must be non-nil",
                                    false,
                                ));
                            }
                        }
                        TargetGroupRefV1::ByMemberIds(ids) => {
                            add_record_count(
                                &mut records,
                                ids.len(),
                                corr,
                                FamilyFieldV1::TargetGroup,
                            )?;
                            for &id in ids {
                                if id == NIL_ID {
                                    return Err(ErrorV1::new(
                                        ErrorCodeV1::InvalidIdentity,
                                        corr,
                                        FamilyFieldV1::TargetGroup,
                                        "target member object ID must be non-nil",
                                        false,
                                    ));
                                }
                            }
                        }
                    },
                    FamilyOptionActionV1::NewGroupName(name) => {
                        validate_text_field(
                            name,
                            &mut payload_bytes,
                            corr,
                            FamilyFieldV1::NewGroupName,
                        )?;
                    }
                    FamilyOptionActionV1::Copy(_) | FamilyOptionActionV1::ConfirmSelection => {}
                },
                ParsedInputV1::Enter | ParsedInputV1::Cancel => {}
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
                    FamilyServiceResultV1::GroupTargetResolved { group_ids } => {
                        add_record_count(
                            &mut records,
                            group_ids.len(),
                            corr,
                            FamilyFieldV1::ServiceReply,
                        )?;
                        for &gid in group_ids {
                            if gid == NIL_ID {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::InvalidIdentity,
                                    corr,
                                    FamilyFieldV1::ServiceReply,
                                    "resolved group ID must be non-nil",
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
