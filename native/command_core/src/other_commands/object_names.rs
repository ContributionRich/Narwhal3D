//! Offline native V1 command-state and planning foundation for `SetObjectName`
//! and `Rename` (Issue `#722`).
//!
//! Public source authority:
//! - `narwhal3d/commands.py`: `SetObjectNameCmd` and `RenameCmd`
//! - `native/command_core/src/protocol.rs`: `Descriptor`, `Descriptor::validate`,
//!   `StepKind`, `OptionKind`, `OptionSpec`, `Value`, `strip`
//! - `native/command_core/src/engine.rs` / `catalog.rs` (read-only boundary references)
//!
//! Compatibility choices not settled by the reference help are marked `OURS:`.
//! `Rename` has no dedicated reference help page and is explicitly `OURS:`.
//!
//! # Honest Activation Boundary
//!
//! This module is an **offline Rust library foundation** under
//! `other_commands::object_names::v1`. It does **not** allocate a production
//! `CommandId`, set `Executor::Native`, add C ABI exports, modify `engine.rs`
//! or `protocol.rs`, or mutate any document directly. Production dispatch in
//! `narwhal3d/commands.py` remains untouched until separately qualified host
//! integration.

/// Version 1 offline Rust contract for `SetObjectName` and `Rename`.
pub mod v1 {
    use crate::protocol::{strip, Descriptor, OptionKind, OptionSpec, StepKind, Value};
    use std::collections::{BTreeMap, BTreeSet};

    /// Required V1 schema version for all inputs, events, service messages,
    /// steps, plans, and errors.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum total
    /// records across nested operand, component, object-fact, selection,
    /// result, patch, and action lists.
    pub const MAX_TOTAL_RECORDS: usize = 65_536;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum planned
    /// output patch instances emitted by one [`PlanV1`].
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS V1 derived target bound: each resolved target occupies 2 records
    /// in `NameTargetsResolved` (`ordered_ids` + `current_names`) and 2 records
    /// in `PlanV1` (`expected_operands` + `patches`), so at most
    /// `MAX_TOTAL_RECORDS / 2` (32,768) targets fit in one resolution/plan.
    pub const MAX_SELECTED_TARGETS: usize = MAX_TOTAL_RECORDS / 2;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum UTF-8 byte
    /// length for any single text field.
    pub const MAX_TEXT_FIELD_BYTES: usize = 16_384;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum aggregate
    /// UTF-8/blob/token payload bytes across one envelope.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES: usize = 33_554_432;

    /// MEASURED (`narwhal3d/commands.py` `SetObjectNameCmd`): prompt for object selection.
    pub const SET_OBJECT_NAME_SELECT_PROMPT: &str = "Select objects:";
    /// MEASURED (`narwhal3d/commands.py` `SetObjectNameCmd`): prompt for the assigned name.
    pub const SET_OBJECT_NAME_NAME_PROMPT: &str = "Object name:";
    /// OURS (`narwhal3d/commands.py` `RenameCmd`): prompt for single-object selection.
    pub const RENAME_SELECT_PROMPT: &str = "Select object to rename:";
    /// OURS (`narwhal3d/commands.py` `RenameCmd`): prompt for the replacement name.
    pub const RENAME_NAME_PROMPT: &str = "New name:";

    /// Three-dimensional coordinate or vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

    /// Non-nil 16-byte stable object identifier.
    pub type ObjectIdV1 = [u8; 16];

    /// Non-nil 16-byte stable group identifier.
    pub type GroupIdV1 = [u8; 16];

    /// Non-nil 16-byte stable layer identifier.
    pub type LayerIdV1 = [u8; 16];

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

    /// Geometry kind discriminator for [`ExactRefV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum GeometryKindV1 {
        Surface,
        Polysurface,
        Solid,
        Curve,
    }

    /// Exact-service authority discriminator for [`ExactRefV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExactAuthorityV1 {
        OcctMasterWithRecipe,
        ExactNurbsWithRecipe,
        ExactPlanarWithRecipe,
    }

    /// Owned bounded exact-service reference plus typed facts.
    ///
    /// Object naming does not consume geometry tokens; defined for V1 contract
    /// completeness and bounded validation.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
    }

    impl ExactRefV1 {
        /// Validates that the token is non-empty, bounded, and backed by a valid recipe.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.token.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Input,
                    "exact reference token must not be empty",
                    false,
                ));
            }
            if self.token.len() > MAX_AGGREGATE_PAYLOAD_BYTES {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    None,
                    FamilyFieldV1::Input,
                    "exact reference token exceeds V1 payload limit",
                    false,
                ));
            }
            if !self.recipe_valid {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    None,
                    FamilyFieldV1::Input,
                    "exact reference requires a valid recipe",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Already-resolved curve frame facts (not consumed by object naming).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CurveFrameFactsV1 {
        pub curve: OperandRefV1,
        pub point: Point3,
        pub tangent: Point3,
    }

    /// Object-naming operation admitted by this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ObjectNameOperationV1 {
        /// MEASURED (`SetObjectNameCmd`): multi-select, `""` clears name,
        /// optional `AppendCounter` toggle, duplicate names allowed.
        SetObjectName,
        /// OURS (`RenameCmd`): single-select, non-empty new name,
        /// case-insensitive uniqueness enforced across other document objects.
        Rename,
    }

    impl ObjectNameOperationV1 {
        /// Canonical command name (`narwhal3d/commands.py`).
        pub const fn command_name(self) -> &'static str {
            match self {
                Self::SetObjectName => "SetObjectName",
                Self::Rename => "Rename",
            }
        }

        /// Builds the matching `protocol::Descriptor` so step kinds, prompt wording,
        /// preselection count, and declared options stay aligned with `protocol.rs`.
        pub fn descriptor(self) -> Descriptor {
            match self {
                Self::SetObjectName => Descriptor {
                    name: self.command_name().to_string(),
                    steps: vec![
                        (
                            SET_OBJECT_NAME_SELECT_PROMPT.to_string(),
                            StepKind::ObjectsMulti,
                        ),
                        (SET_OBJECT_NAME_NAME_PROMPT.to_string(), StepKind::Text),
                    ],
                    variable_points: false,
                    options: vec![OptionSpec {
                        name: "AppendCounter".to_string(),
                        kind: OptionKind::Toggle,
                        default: Some(Value::Bool(false)),
                    }],
                    preselect_names: 1,
                    cancel_on_empty_set: true,
                    silent_empty_cancel: false,
                    mode_switches: Vec::new(),
                    step_options: Vec::new(),
                },
                Self::Rename => Descriptor {
                    name: self.command_name().to_string(),
                    steps: vec![
                        (RENAME_SELECT_PROMPT.to_string(), StepKind::Objects),
                        (RENAME_NAME_PROMPT.to_string(), StepKind::Text),
                    ],
                    variable_points: false,
                    // OURS: Rename declares no reference options.
                    options: Vec::new(),
                    preselect_names: 1,
                    cancel_on_empty_set: false,
                    silent_empty_cancel: false,
                    mode_switches: Vec::new(),
                    step_options: Vec::new(),
                },
            }
        }
    }

    /// Authoritative immutable object-name fact supplied in document row order.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ObjectNameFactV1 {
        pub operand: OperandRefV1,
        pub current_name: String,
    }

    /// Family options for `SetObjectName` / `Rename`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub struct ObjectNameOptionsV1 {
        pub append_counter: bool,
    }

    /// Family-specific initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyInputV1 {
        pub operation: ObjectNameOperationV1,
        pub object_facts: Vec<ObjectNameFactV1>,
        pub options: ObjectNameOptionsV1,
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

    /// Family-typed selection input by stable IDs or typed object names.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum ObjectSelectionV1 {
        Ids(Vec<ObjectIdV1>),
        Names(Vec<String>),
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
        ObjectSelection(ObjectSelectionV1),
        SuppliedName(String),
        AppendCounter(bool),
        ConfirmSelection,
    }

    /// Service kind discriminator for [`ServiceCorrelationV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveNameTargets,
        /// OURS: constructible refusal-control discriminator for wrong-kind tests.
        UnexpectedKindControl,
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
        ResolveNameTargets {
            selected_ids: Vec<ObjectIdV1>,
            names: Vec<String>,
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
        NameTargetsResolved {
            ordered_ids: Vec<ObjectIdV1>,
            current_names: Vec<String>,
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

    /// Interactive prompt stage for `SetObjectName` / `Rename`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ObjectNamePromptStageV1 {
        SelectObjects,
        EnterName,
    }

    /// Family prompt snapshot returned while awaiting interactive input.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyPromptV1 {
        pub operation: ObjectNameOperationV1,
        pub stage: ObjectNamePromptStageV1,
        pub prompt: String,
        pub append_counter: bool,
        pub staged_ids: Vec<ObjectIdV1>,
        pub staged_names: Vec<String>,
    }

    /// Declared source-compatible session actions offered at an interactive prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        ConfirmSelection,
        ToggleAppendCounter,
        Cancel,
    }

    /// Explicit no-change reason when `SetObjectName` matches every target's current name.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        NamesUnchanged,
    }

    impl FamilyNoChangeV1 {
        /// MEASURED (`narwhal3d/commands.py:SetObjectNameCmd`): status message on no-op.
        pub const fn message(self) -> &'static str {
            match self {
                Self::NamesUnchanged => "SetObjectName: names are unchanged",
            }
        }
    }

    /// Document history-record intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Single stable-ID attribute name patch with optimistic old-name precondition.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct NamePatchV1 {
        pub id: ObjectIdV1,
        pub expected_old_name: String,
        pub new_name: String,
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPlanV1 {
        ObjectNames {
            operation: ObjectNameOperationV1,
            patches: Vec<NamePatchV1>,
            append_counter: bool,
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

    impl PlanV1 {
        /// Validates schema version, identity, non-deletion, resource bounds,
        /// operand matching, and family invariants for this immutable plan.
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
            if !self.consume_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "object name patches modify attributes in place and must have empty consume_ids",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "object name plan requires ExistingSingleRecordOnApply history intent",
                    false,
                ));
            }

            validate_operands(&self.expected_operands, corr, true)?;

            let FamilyPlanV1::ObjectNames {
                operation,
                patches,
                append_counter,
            } = &self.family;

            if patches.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::MissingObject,
                    corr,
                    FamilyFieldV1::Patches,
                    "object name plan must contain at least one patch",
                    false,
                ));
            }
            if patches.len() > MAX_OUTPUT_INSTANCES {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Patches,
                    format!(
                        "planned patch count {} exceeds V1 output limit {MAX_OUTPUT_INSTANCES}",
                        patches.len()
                    ),
                    false,
                ));
            }

            let operand_records = count_operand_records(&self.expected_operands, corr)?;
            let total_records = checked_sum(
                &[operand_records, self.consume_ids.len(), patches.len()],
                corr,
                FamilyFieldV1::Plan,
            )?;
            if total_records > MAX_TOTAL_RECORDS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    format!(
                        "plan record count {total_records} exceeds V1 limit {MAX_TOTAL_RECORDS}"
                    ),
                    false,
                ));
            }

            if *operation == ObjectNameOperationV1::Rename {
                if *append_counter {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::Options,
                        "Rename plan cannot enable AppendCounter",
                        false,
                    ));
                }
                if patches.len() != 1 {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::Patches,
                        "Rename plan must contain exactly one patch",
                        false,
                    ));
                }
                if let Some(first_patch) = patches.first() {
                    if strip(&first_patch.new_name).is_empty() {
                        return Err(make_error(
                            ErrorCodeV1::EmptyRename,
                            corr,
                            FamilyFieldV1::SuppliedName,
                            "Rename plan requires a non-empty new_name",
                            false,
                        ));
                    }
                }
            }

            let mut payload_bytes: usize = 0;
            let mut seen_patch_ids = BTreeSet::new();
            for patch in patches {
                if is_nil_id(patch.id) || !seen_patch_ids.insert(patch.id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Patches,
                        "name patch IDs must be nonnil and unique",
                        false,
                    ));
                }
                validate_text_field(
                    &patch.expected_old_name,
                    &mut payload_bytes,
                    corr,
                    FamilyFieldV1::Patches,
                )?;
                validate_text_field(
                    &patch.new_name,
                    &mut payload_bytes,
                    corr,
                    FamilyFieldV1::Patches,
                )?;
            }

            let mut seen_operand_ids = BTreeSet::new();
            for op in &self.expected_operands {
                if !seen_operand_ids.insert(op.object_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Operands,
                        "expected_operands must not contain duplicate object IDs",
                        false,
                    ));
                }
            }
            let patch_ids_ordered: Vec<ObjectIdV1> = patches.iter().map(|p| p.id).collect();
            let operand_ids_ordered: Vec<ObjectIdV1> =
                self.expected_operands.iter().map(|o| o.object_id).collect();
            if patch_ids_ordered != operand_ids_ordered {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "expected_operands must match the exact ordered patch target IDs",
                    false,
                ));
            }

            Ok(())
        }

        /// Verifies optimistic acknowledgement preconditions against the live
        /// document identity, revision, and object-name snapshot before host
        /// publication.
        ///
        /// Rejects with [`ErrorCodeV1::InvalidIdentity`] if `live_document_id`
        /// does not match `self.correlation.document_id`,
        /// [`ErrorCodeV1::StaleRevision`] if the document revision, operand
        /// revision, or any target object's `current_name` changed since
        /// planning, or [`ErrorCodeV1::MissingObject`] if a target vanished.
        pub fn verify_preconditions(
            &self,
            live_document_id: [u8; 16],
            live_revision: u64,
            live_objects: &[ObjectNameFactV1],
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

            let mut live_by_id: BTreeMap<ObjectIdV1, &ObjectNameFactV1> = BTreeMap::new();
            for fact in live_objects {
                live_by_id.insert(fact.operand.object_id, fact);
            }

            let FamilyPlanV1::ObjectNames {
                operation, patches, ..
            } = &self.family;

            for (expected_op, patch) in self.expected_operands.iter().zip(patches.iter()) {
                let Some(live) = live_by_id.get(&patch.id) else {
                    return Err(make_error(
                        ErrorCodeV1::MissingObject,
                        corr,
                        FamilyFieldV1::Patches,
                        "target object is no longer present in the live document",
                        false,
                    ));
                };
                if live.operand.revision != expected_op.revision {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Operands,
                        "target object revision changed between planning and acknowledgement",
                        false,
                    ));
                }
                if live.current_name != patch.expected_old_name {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Patches,
                        "target object name changed between planning and acknowledgement",
                        false,
                    ));
                }
            }

            if *operation == ObjectNameOperationV1::Rename {
                if let Some(patch) = patches.first() {
                    let new_lower = patch.new_name.to_lowercase();
                    if live_objects.iter().any(|fact| {
                        fact.operand.object_id != patch.id
                            && fact.current_name.to_lowercase() == new_lower
                    }) {
                        return Err(make_error(
                            ErrorCodeV1::DuplicateRenameTarget,
                            corr,
                            FamilyFieldV1::Patches,
                            format!(
                                "Rename: refused -- an object is already named {} (names must be unique)",
                                bounded_name_preview(&patch.new_name)
                            ),
                            false,
                        ));
                    }
                }
            }

            Ok(())
        }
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
        MissingObject,
        EmptyRename,
        DuplicateRenameTarget,
    }

    /// Field locator identifying which part of an envelope or state caused an error.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        Operands,
        Frame,
        ObjectFacts,
        Options,
        Selection,
        SuppliedName,
        Input,
        ServiceReply,
        Plan,
        Patches,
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
    struct PendingService {
        request: ServiceRequestV1,
        selected_ids: Vec<ObjectIdV1>,
        names: Vec<String>,
        supplied_name: String,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Phase {
        AwaitSelection {
            staged_ids: Vec<ObjectIdV1>,
            staged_names: Vec<String>,
        },
        AwaitName {
            selected_ids: Vec<ObjectIdV1>,
            selected_names: Vec<String>,
        },
        AwaitService(PendingService),
        Closed,
    }

    /// Independent offline state machine for `SetObjectName` and `Rename`.
    ///
    /// Each `Session` owns its own request watermark, service-request counter,
    /// staged targets, and options. Independent sessions never share mutable state.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        operation: ObjectNameOperationV1,
        append_counter: bool,
        document_rows: Vec<ObjectNameFactV1>,
        document_by_id: BTreeMap<ObjectIdV1, usize>,
        name_index: BTreeMap<String, Vec<usize>>,
        phase: Phase,
    }

    impl Session {
        /// Validates the complete V1 initial snapshot and constructs an
        /// independent `Session` together with its first [`StepV1`].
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
                validate_frame(frame, corr)?;
            }

            let operand_records = count_operand_records(&input.operands, corr)?;
            let fact_components = input
                .family
                .object_facts
                .iter()
                .filter(|f| f.operand.component.is_some())
                .count();
            let fact_records = checked_sum(
                &[input.family.object_facts.len(), fact_components],
                corr,
                FamilyFieldV1::ObjectFacts,
            )?;
            let total_records =
                checked_sum(&[operand_records, fact_records], corr, FamilyFieldV1::Input)?;
            if total_records > MAX_TOTAL_RECORDS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Input,
                    format!(
                        "input record count {total_records} exceeds V1 limit {MAX_TOTAL_RECORDS}"
                    ),
                    false,
                ));
            }

            validate_operands(&input.operands, corr, true)?;

            let mut payload_bytes: usize = 0;
            let mut document_by_id = BTreeMap::new();
            let mut name_index: BTreeMap<String, Vec<usize>> = BTreeMap::new();
            for (idx, fact) in input.family.object_facts.iter().enumerate() {
                if is_nil_id(fact.operand.object_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ObjectFacts,
                        "document object_id must be nonnil",
                        false,
                    ));
                }
                if fact.operand.component.is_some() {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::ObjectFacts,
                        "object name facts cannot target sub-object components",
                        false,
                    ));
                }
                validate_text_field(
                    &fact.current_name,
                    &mut payload_bytes,
                    corr,
                    FamilyFieldV1::ObjectFacts,
                )?;
                if document_by_id.insert(fact.operand.object_id, idx).is_some() {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ObjectFacts,
                        "duplicate object_id in object_facts",
                        false,
                    ));
                }
                name_index
                    .entry(fact.current_name.to_lowercase())
                    .or_default()
                    .push(idx);
            }

            // Validate preselected operand revisions against each other and against object_facts.
            let mut seen_preselected = BTreeMap::new();
            for op in &input.operands {
                if let Some(&prev_rev) = seen_preselected.get(&op.object_id) {
                    if prev_rev != op.revision {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::Operands,
                            "conflicting revisions for the same preselected object_id",
                            false,
                        ));
                    }
                } else {
                    seen_preselected.insert(op.object_id, op.revision);
                }
                if let Some(&row_idx) = document_by_id.get(&op.object_id) {
                    if let Some(fact) = input.family.object_facts.get(row_idx) {
                        if fact.operand.revision != op.revision {
                            return Err(make_error(
                                ErrorCodeV1::StaleRevision,
                                corr,
                                FamilyFieldV1::Operands,
                                "preselected operand revision does not match object_facts revision",
                                false,
                            ));
                        }
                    }
                }
            }

            let operation = input.family.operation;
            if operation == ObjectNameOperationV1::Rename && input.family.options.append_counter {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Options,
                    "Rename: AppendCounter option is not implemented yet",
                    false,
                ));
            }

            let descriptor = operation.descriptor();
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
                operation,
                append_counter: input.family.options.append_counter,
                document_rows: input.family.object_facts,
                document_by_id,
                name_index,
                phase: Phase::Closed,
            };

            if input.operands.is_empty() {
                session.phase = Phase::AwaitSelection {
                    staged_ids: Vec::new(),
                    staged_names: Vec::new(),
                };
                let step = StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: input.correlation,
                    outcome: StepOutcomeV1::AwaitInput {
                        prompt: session.current_prompt(),
                        diagnostic: None,
                        actions: session.current_actions(),
                    },
                };
                return Ok((session, step));
            }

            // Preselection check: every preselected object must exist in the snapshot.
            let mut preselected_ids = Vec::new();
            let mut seen_ids = BTreeSet::new();
            for op in &input.operands {
                if !session.document_by_id.contains_key(&op.object_id) {
                    let step = StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: input.correlation,
                        outcome: StepOutcomeV1::Refused {
                            error: make_error(
                                ErrorCodeV1::MissingObject,
                                corr,
                                FamilyFieldV1::Operands,
                                format!(
                                    "{}: preselected object is not in the document",
                                    operation.command_name()
                                ),
                                false,
                            ),
                            terminal: true,
                        },
                    };
                    return Ok((session, step));
                }
                if seen_ids.insert(op.object_id) {
                    preselected_ids.push(op.object_id);
                    if operation == ObjectNameOperationV1::Rename {
                        // Rename uses StepKind::Objects with preselect_names = 1:
                        // only the first preselected object fills the step.
                        break;
                    }
                }
            }

            if preselected_ids.len() > MAX_SELECTED_TARGETS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Operands,
                    format!(
                        "preselected target count {} exceeds V1 target limit {MAX_SELECTED_TARGETS}",
                        preselected_ids.len()
                    ),
                    false,
                ));
            }

            session.phase = Phase::AwaitName {
                selected_ids: preselected_ids,
                selected_names: Vec::new(),
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: input.correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: session.current_prompt(),
                    diagnostic: None,
                    actions: session.current_actions(),
                },
            };
            Ok((session, step))
        }

        /// Advances the session with one parsed user input or one correlated
        /// service reply.
        ///
        /// Closed sessions are checked first and return
        /// [`ErrorCodeV1::AlreadyComplete`]. Any rejected malformed, wrong-version,
        /// wrong-identity, stale-revision, out-of-order, or mismatched-reply event
        /// leaves the prior state and request watermark completely unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            // 1. Closed session is always checked first.
            if matches!(self.phase, Phase::Closed) {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Session,
                    "object name session is already complete",
                    false,
                ));
            }

            // 2. Envelope schema version, payload bounds, and finite checks.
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

            // 3. Identity and document revision checks.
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

            // 4. Request sequence watermark checks.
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

            // 5. Pending-service correlation or family transition.
            match event.value {
                EventValueV1::ServiceReply(reply) => {
                    self.handle_service_reply(event.correlation, reply)
                }
                EventValueV1::Parsed(parsed) => self.handle_parsed_input(event.correlation, parsed),
            }
        }

        /// Returns `true` when the session has reached a terminal state.
        pub fn is_closed(&self) -> bool {
            matches!(self.phase, Phase::Closed)
        }

        /// Returns the session's immutable initial correlation at request 1.
        pub fn correlation(&self) -> CorrelationV1 {
            CorrelationV1 {
                session_id: self.session_id,
                request_id: 1,
                document_id: self.document_id,
                document_revision: self.document_revision,
            }
        }

        /// Returns the last accepted request ID watermark.
        pub const fn last_accepted_request_id(&self) -> u64 {
            self.last_request_id
        }

        /// Returns the currently outstanding service request, if awaiting one.
        pub fn pending_service_request(&self) -> Option<&ServiceRequestV1> {
            match &self.phase {
                Phase::AwaitService(pending) => Some(&pending.request),
                Phase::AwaitSelection { .. } | Phase::AwaitName { .. } | Phase::Closed => None,
            }
        }

        /// Returns the active operation for this session.
        pub const fn operation(&self) -> ObjectNameOperationV1 {
            self.operation
        }

        /// Returns the current `AppendCounter` option value.
        pub const fn append_counter(&self) -> bool {
            self.append_counter
        }

        fn last_correlation(&self) -> CorrelationV1 {
            CorrelationV1 {
                session_id: self.session_id,
                request_id: self.last_request_id,
                document_id: self.document_id,
                document_revision: self.document_revision,
            }
        }

        fn current_prompt(&self) -> FamilyPromptV1 {
            match &self.phase {
                Phase::AwaitSelection {
                    staged_ids,
                    staged_names,
                } => FamilyPromptV1 {
                    operation: self.operation,
                    stage: ObjectNamePromptStageV1::SelectObjects,
                    prompt: match self.operation {
                        ObjectNameOperationV1::SetObjectName => {
                            SET_OBJECT_NAME_SELECT_PROMPT.to_string()
                        }
                        ObjectNameOperationV1::Rename => RENAME_SELECT_PROMPT.to_string(),
                    },
                    append_counter: self.append_counter,
                    staged_ids: staged_ids.clone(),
                    staged_names: staged_names.clone(),
                },
                Phase::AwaitName {
                    selected_ids,
                    selected_names,
                } => FamilyPromptV1 {
                    operation: self.operation,
                    stage: ObjectNamePromptStageV1::EnterName,
                    prompt: match self.operation {
                        ObjectNameOperationV1::SetObjectName => {
                            SET_OBJECT_NAME_NAME_PROMPT.to_string()
                        }
                        ObjectNameOperationV1::Rename => RENAME_NAME_PROMPT.to_string(),
                    },
                    append_counter: self.append_counter,
                    staged_ids: selected_ids.clone(),
                    staged_names: selected_names.clone(),
                },
                Phase::AwaitService(pending) => FamilyPromptV1 {
                    operation: self.operation,
                    stage: ObjectNamePromptStageV1::EnterName,
                    prompt: match self.operation {
                        ObjectNameOperationV1::SetObjectName => {
                            SET_OBJECT_NAME_NAME_PROMPT.to_string()
                        }
                        ObjectNameOperationV1::Rename => RENAME_NAME_PROMPT.to_string(),
                    },
                    append_counter: self.append_counter,
                    staged_ids: pending.selected_ids.clone(),
                    staged_names: pending.names.clone(),
                },
                Phase::Closed => FamilyPromptV1 {
                    operation: self.operation,
                    stage: ObjectNamePromptStageV1::EnterName,
                    prompt: String::new(),
                    append_counter: self.append_counter,
                    staged_ids: Vec::new(),
                    staged_names: Vec::new(),
                },
            }
        }

        fn current_actions(&self) -> Vec<ActionV1> {
            match (&self.phase, self.operation) {
                (Phase::AwaitSelection { .. }, ObjectNameOperationV1::SetObjectName) => vec![
                    ActionV1::ConfirmSelection,
                    ActionV1::ToggleAppendCounter,
                    ActionV1::Cancel,
                ],
                (Phase::AwaitSelection { .. }, ObjectNameOperationV1::Rename) => {
                    vec![ActionV1::ConfirmSelection, ActionV1::Cancel]
                }
                (Phase::AwaitName { .. }, ObjectNameOperationV1::SetObjectName) => {
                    vec![ActionV1::ToggleAppendCounter, ActionV1::Cancel]
                }
                (Phase::AwaitName { .. }, ObjectNameOperationV1::Rename) => {
                    vec![ActionV1::Cancel]
                }
                _ => Vec::new(),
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
                        "session is awaiting ResolveNameTargets reply; only the pending reply or Cancel is accepted",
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

            if let ParsedInputV1::AppendCounter(value) = parsed {
                self.last_request_id = correlation.request_id;
                if self.operation == ObjectNameOperationV1::Rename {
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Refused {
                            error: make_error(
                                ErrorCodeV1::UnsupportedRoute,
                                Some(correlation),
                                FamilyFieldV1::Options,
                                "Rename: the AppendCounter option is not implemented yet",
                                true,
                            ),
                            terminal: false,
                        },
                    });
                }
                self.append_counter = value;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::AwaitInput {
                        prompt: self.current_prompt(),
                        diagnostic: None,
                        actions: self.current_actions(),
                    },
                });
            }

            match self.phase.clone() {
                Phase::AwaitSelection {
                    staged_ids,
                    staged_names,
                } => self.handle_selection_input(correlation, parsed, staged_ids, staged_names),
                Phase::AwaitName {
                    selected_ids,
                    selected_names,
                } => self.handle_name_input(correlation, parsed, selected_ids, selected_names),
                Phase::AwaitService(_) | Phase::Closed => Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(correlation),
                    FamilyFieldV1::Session,
                    "session is not awaiting input",
                    false,
                )),
            }
        }

        fn handle_selection_input(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
            mut staged_ids: Vec<ObjectIdV1>,
            mut staged_names: Vec<String>,
        ) -> Result<StepV1, ErrorV1> {
            match parsed {
                ParsedInputV1::Enter | ParsedInputV1::ConfirmSelection => {
                    if staged_ids.is_empty() && staged_names.is_empty() {
                        self.last_request_id = correlation.request_id;
                        if self.operation == ObjectNameOperationV1::SetObjectName {
                            // MEASURED: SetObjectNameCmd sets cancel_on_empty_set = True.
                            self.phase = Phase::Closed;
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::Cancelled,
                            });
                        }
                        // MEASURED: Rename uses StepKind::Objects which stays on "Nothing selected".
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.current_prompt(),
                                diagnostic: Some(make_error(
                                    ErrorCodeV1::MissingObject,
                                    Some(correlation),
                                    FamilyFieldV1::Selection,
                                    "Nothing selected",
                                    true,
                                )),
                                actions: self.current_actions(),
                            },
                        });
                    }
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::AwaitName {
                        selected_ids: staged_ids,
                        selected_names: staged_names,
                    };
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.current_prompt(),
                            diagnostic: None,
                            actions: self.current_actions(),
                        },
                    })
                }
                ParsedInputV1::Select(operands) => {
                    if operands.is_empty() {
                        self.last_request_id = correlation.request_id;
                        return Ok(self.retry_selection_diagnostic(
                            correlation,
                            ErrorCodeV1::MissingObject,
                            "Nothing selected",
                        ));
                    }
                    for op in &operands {
                        let Some(&row_idx) = self.document_by_id.get(&op.object_id) else {
                            self.last_request_id = correlation.request_id;
                            return Ok(self.retry_selection_diagnostic(
                                correlation,
                                ErrorCodeV1::MissingObject,
                                format!(
                                    "{}: selected object is not in the document",
                                    self.operation.command_name()
                                ),
                            ));
                        };
                        if let Some(fact) = self.document_rows.get(row_idx) {
                            if fact.operand.revision != op.revision {
                                return Err(make_error(
                                    ErrorCodeV1::StaleRevision,
                                    Some(correlation),
                                    FamilyFieldV1::Operands,
                                    "selected operand revision does not match document snapshot",
                                    false,
                                ));
                            }
                        }
                    }
                    let ids: Vec<ObjectIdV1> = operands.iter().map(|op| op.object_id).collect();
                    self.stage_ids(correlation, &mut staged_ids, &staged_names, &ids)
                }
                ParsedInputV1::ObjectSelection(ObjectSelectionV1::Ids(ids)) => {
                    if ids.is_empty() {
                        self.last_request_id = correlation.request_id;
                        return Ok(self.retry_selection_diagnostic(
                            correlation,
                            ErrorCodeV1::MissingObject,
                            "Nothing selected",
                        ));
                    }
                    for id in &ids {
                        if !self.document_by_id.contains_key(id) {
                            self.last_request_id = correlation.request_id;
                            return Ok(self.retry_selection_diagnostic(
                                correlation,
                                ErrorCodeV1::MissingObject,
                                format!(
                                    "{}: selected object is not in the document",
                                    self.operation.command_name()
                                ),
                            ));
                        }
                    }
                    self.stage_ids(correlation, &mut staged_ids, &staged_names, &ids)
                }
                ParsedInputV1::ObjectSelection(ObjectSelectionV1::Names(names)) => {
                    if names.is_empty() {
                        self.last_request_id = correlation.request_id;
                        return Ok(self.retry_selection_diagnostic(
                            correlation,
                            ErrorCodeV1::MissingObject,
                            "Nothing selected",
                        ));
                    }
                    self.stage_names(correlation, &mut staged_ids, &mut staged_names, &names)
                }
                ParsedInputV1::Text(raw) => {
                    let trimmed = strip(&raw);
                    if trimmed.is_empty() {
                        return self.handle_selection_input(
                            correlation,
                            ParsedInputV1::Enter,
                            staged_ids,
                            staged_names,
                        );
                    }
                    self.stage_names(
                        correlation,
                        &mut staged_ids,
                        &mut staged_names,
                        &[trimmed.to_string()],
                    )
                }
                ParsedInputV1::Point(_)
                | ParsedInputV1::Scalar(_)
                | ParsedInputV1::SuppliedName(_) => {
                    self.last_request_id = correlation.request_id;
                    Ok(self.retry_selection_diagnostic(
                        correlation,
                        ErrorCodeV1::UnsupportedRoute,
                        format!(
                            "{}: expected object selection, ConfirmSelection/Enter, or Cancel",
                            self.operation.command_name()
                        ),
                    ))
                }
                ParsedInputV1::Cancel | ParsedInputV1::AppendCounter(_) => {
                    unreachable_handled_earlier(correlation)
                }
            }
        }

        fn stage_ids(
            &mut self,
            correlation: CorrelationV1,
            staged_ids: &mut Vec<ObjectIdV1>,
            staged_names: &[String],
            ids: &[ObjectIdV1],
        ) -> Result<StepV1, ErrorV1> {
            let mut unique_new = Vec::new();
            let mut seen: BTreeSet<ObjectIdV1> = staged_ids.iter().copied().collect();
            for &id in ids {
                if seen.insert(id) {
                    unique_new.push(id);
                }
            }
            if self.operation == ObjectNameOperationV1::Rename {
                if ids.len() > 1 || unique_new.len() > 1 {
                    self.last_request_id = correlation.request_id;
                    return Ok(self.retry_selection_diagnostic(
                        correlation,
                        ErrorCodeV1::UnsupportedRoute,
                        "Rename: select one object to rename",
                    ));
                }
                let Some(&target_id) = ids.first() else {
                    self.last_request_id = correlation.request_id;
                    return Ok(self.retry_selection_diagnostic(
                        correlation,
                        ErrorCodeV1::MissingObject,
                        "Nothing selected",
                    ));
                };
                self.last_request_id = correlation.request_id;
                self.phase = Phase::AwaitName {
                    selected_ids: vec![target_id],
                    selected_names: Vec::new(),
                };
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::AwaitInput {
                        prompt: self.current_prompt(),
                        diagnostic: None,
                        actions: self.current_actions(),
                    },
                });
            }

            let next_count = staged_ids
                .len()
                .checked_add(unique_new.len())
                .ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        Some(correlation),
                        FamilyFieldV1::Selection,
                        "selection count overflow",
                        false,
                    )
                })?;
            if next_count > MAX_SELECTED_TARGETS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Selection,
                    format!(
                        "staged selection count {next_count} exceeds V1 target limit {MAX_SELECTED_TARGETS}"
                    ),
                    false,
                ));
            }
            check_staged_envelope_records(
                next_count,
                staged_names.len(),
                self.current_actions().len(),
                correlation,
            )?;
            staged_ids.extend(unique_new);
            self.last_request_id = correlation.request_id;
            self.phase = Phase::AwaitSelection {
                staged_ids: staged_ids.clone(),
                staged_names: staged_names.to_vec(),
            };
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: self.current_prompt(),
                    diagnostic: None,
                    actions: self.current_actions(),
                },
            })
        }

        fn stage_names(
            &mut self,
            correlation: CorrelationV1,
            staged_ids: &mut Vec<ObjectIdV1>,
            staged_names: &mut Vec<String>,
            names: &[String],
        ) -> Result<StepV1, ErrorV1> {
            let mut normalized = Vec::with_capacity(names.len());
            for raw in names {
                let trimmed = strip(raw);
                if trimmed.is_empty() {
                    self.last_request_id = correlation.request_id;
                    return Ok(self.retry_selection_diagnostic(
                        correlation,
                        ErrorCodeV1::MissingObject,
                        format!(
                            "{}: object name cannot be empty",
                            self.operation.command_name()
                        ),
                    ));
                }
                normalized.push(trimmed.to_string());
            }

            if self.operation == ObjectNameOperationV1::Rename && normalized.len() > 1 {
                self.last_request_id = correlation.request_id;
                return Ok(self.retry_selection_diagnostic(
                    correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    "Rename: select one object to rename",
                ));
            }

            // Lookup each distinct normalized key once via `self.name_index` in document row order.
            let mut matched_ids = Vec::new();
            let mut seen_ids: BTreeSet<ObjectIdV1> = staged_ids.iter().copied().collect();
            let mut resolved_keys: BTreeMap<String, Vec<ObjectIdV1>> = BTreeMap::new();
            for name in &normalized {
                let lower = name.to_lowercase();
                if resolved_keys.contains_key(&lower) {
                    continue;
                }
                let Some(row_indices) = self.name_index.get(&lower) else {
                    // MEASURED (`narwhal3d/commands.py:_feed_objects_multi_step`):
                    // an unknown typed name clears pending multi-selection so confirming
                    // never silently proceeds with only the valid subset.
                    if self.operation == ObjectNameOperationV1::SetObjectName {
                        staged_ids.clear();
                        staged_names.clear();
                        self.phase = Phase::AwaitSelection {
                            staged_ids: Vec::new(),
                            staged_names: Vec::new(),
                        };
                    }
                    self.last_request_id = correlation.request_id;
                    return Ok(self.retry_selection_diagnostic(
                        correlation,
                        ErrorCodeV1::MissingObject,
                        format!(
                            "{}: no object named {}",
                            self.operation.command_name(),
                            bounded_name_preview(name)
                        ),
                    ));
                };
                let mut key_ids = Vec::new();
                for &row_idx in row_indices {
                    if let Some(fact) = self.document_rows.get(row_idx) {
                        key_ids.push(fact.operand.object_id);
                        if self.operation == ObjectNameOperationV1::Rename {
                            break;
                        }
                    }
                }
                if key_ids.is_empty() {
                    if self.operation == ObjectNameOperationV1::SetObjectName {
                        staged_ids.clear();
                        staged_names.clear();
                        self.phase = Phase::AwaitSelection {
                            staged_ids: Vec::new(),
                            staged_names: Vec::new(),
                        };
                    }
                    self.last_request_id = correlation.request_id;
                    return Ok(self.retry_selection_diagnostic(
                        correlation,
                        ErrorCodeV1::MissingObject,
                        format!(
                            "{}: no object named {}",
                            self.operation.command_name(),
                            bounded_name_preview(name)
                        ),
                    ));
                }
                for &id in &key_ids {
                    if seen_ids.insert(id) {
                        matched_ids.push(id);
                    }
                }
                resolved_keys.insert(lower, key_ids);
            }

            let next_id_count =
                staged_ids
                    .len()
                    .checked_add(matched_ids.len())
                    .ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Selection,
                            "selection count overflow",
                            false,
                        )
                    })?;
            if next_id_count > MAX_SELECTED_TARGETS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Selection,
                    format!(
                        "staged selection count {next_id_count} exceeds V1 target limit {MAX_SELECTED_TARGETS}"
                    ),
                    false,
                ));
            }

            // Enforce envelope record and aggregate payload limits across staged names + actions
            // before mutating phase or watermark.
            let next_name_count = staged_names
                .len()
                .checked_add(normalized.len())
                .ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        Some(correlation),
                        FamilyFieldV1::Selection,
                        "staged name count overflow",
                        false,
                    )
                })?;
            check_staged_envelope_records(
                next_id_count,
                next_name_count,
                self.current_actions().len(),
                correlation,
            )?;
            let mut staged_payload_bytes: usize = 0;
            for existing in staged_names.iter().chain(normalized.iter()) {
                validate_text_field(
                    existing,
                    &mut staged_payload_bytes,
                    Some(correlation),
                    FamilyFieldV1::Selection,
                )?;
            }

            if self.operation == ObjectNameOperationV1::Rename {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::AwaitName {
                    selected_ids: matched_ids,
                    selected_names: normalized,
                };
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::AwaitInput {
                        prompt: self.current_prompt(),
                        diagnostic: None,
                        actions: self.current_actions(),
                    },
                });
            }

            staged_ids.extend(matched_ids);
            staged_names.extend(normalized);
            self.last_request_id = correlation.request_id;
            self.phase = Phase::AwaitSelection {
                staged_ids: staged_ids.clone(),
                staged_names: staged_names.clone(),
            };
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: self.current_prompt(),
                    diagnostic: None,
                    actions: self.current_actions(),
                },
            })
        }

        fn retry_selection_diagnostic(
            &self,
            correlation: CorrelationV1,
            code: ErrorCodeV1,
            diagnostic: impl Into<String>,
        ) -> StepV1 {
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: self.current_prompt(),
                    diagnostic: Some(make_error(
                        code,
                        Some(correlation),
                        FamilyFieldV1::Selection,
                        diagnostic,
                        true,
                    )),
                    actions: self.current_actions(),
                },
            }
        }

        fn handle_name_input(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
            selected_ids: Vec<ObjectIdV1>,
            selected_names: Vec<String>,
        ) -> Result<StepV1, ErrorV1> {
            match parsed {
                ParsedInputV1::Enter => {
                    // MEASURED (`narwhal3d/commands.py:_feed`): empty Enter on a fixed TEXT step cancels.
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    })
                }
                ParsedInputV1::SuppliedName(raw) | ParsedInputV1::Text(raw) => {
                    let trimmed = strip(&raw);
                    if trimmed.is_empty() {
                        self.last_request_id = correlation.request_id;
                        let (code, msg) = match self.operation {
                            ObjectNameOperationV1::Rename => {
                                (ErrorCodeV1::EmptyRename, "Rename: no new name given")
                            }
                            ObjectNameOperationV1::SetObjectName => (
                                ErrorCodeV1::UnsupportedRoute,
                                "SetObjectName: enter an object name, or \"\" to clear",
                            ),
                        };
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.current_prompt(),
                                diagnostic: Some(make_error(
                                    code,
                                    Some(correlation),
                                    FamilyFieldV1::SuppliedName,
                                    msg,
                                    true,
                                )),
                                actions: self.current_actions(),
                            },
                        });
                    }

                    let effective_name = match self.operation {
                        ObjectNameOperationV1::SetObjectName => {
                            // MEASURED (`narwhal3d/commands.py:SetObjectNameCmd`):
                            // two quote characters clear the object name to "".
                            if trimmed == "\"\"" {
                                String::new()
                            } else {
                                trimmed.to_string()
                            }
                        }
                        ObjectNameOperationV1::Rename => trimmed.to_string(),
                    };

                    // Pre-check combined plan payload (old names + formatted new names)
                    // before entering AwaitService so callers stay at EnterName and can retry.
                    let mut combined_payload_bytes: usize = 0;
                    for &id in &selected_ids {
                        if let Some(&row_idx) = self.document_by_id.get(&id) {
                            if let Some(fact) = self.document_rows.get(row_idx) {
                                validate_text_field(
                                    &fact.current_name,
                                    &mut combined_payload_bytes,
                                    Some(correlation),
                                    FamilyFieldV1::SuppliedName,
                                )?;
                            }
                        }
                    }
                    let preview_new_names = compute_set_object_names(
                        &effective_name,
                        self.append_counter
                            && self.operation == ObjectNameOperationV1::SetObjectName,
                        selected_ids.len(),
                        correlation,
                    )?;
                    for candidate in &preview_new_names {
                        validate_text_field(
                            candidate,
                            &mut combined_payload_bytes,
                            Some(correlation),
                            FamilyFieldV1::SuppliedName,
                        )?;
                    }

                    let request = self.issue_service_request(
                        correlation,
                        selected_ids,
                        selected_names,
                        effective_name,
                    )?;
                    self.last_request_id = correlation.request_id;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitService { request },
                    })
                }
                ParsedInputV1::Point(_)
                | ParsedInputV1::Scalar(_)
                | ParsedInputV1::Select(_)
                | ParsedInputV1::ObjectSelection(_)
                | ParsedInputV1::ConfirmSelection => {
                    self.last_request_id = correlation.request_id;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.current_prompt(),
                            diagnostic: Some(make_error(
                                ErrorCodeV1::UnsupportedRoute,
                                Some(correlation),
                                FamilyFieldV1::SuppliedName,
                                format!(
                                    "{}: expected object name text or Cancel",
                                    self.operation.command_name()
                                ),
                                true,
                            )),
                            actions: self.current_actions(),
                        },
                    })
                }
                ParsedInputV1::Cancel | ParsedInputV1::AppendCounter(_) => {
                    unreachable_handled_earlier(correlation)
                }
            }
        }

        fn issue_service_request(
            &mut self,
            correlation: CorrelationV1,
            selected_ids: Vec<ObjectIdV1>,
            names: Vec<String>,
            supplied_name: String,
        ) -> Result<ServiceRequestV1, ErrorV1> {
            let service_request_id = self.next_service_request_id;
            let next_id = service_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Session,
                    "service_request_id counter overflow",
                    false,
                )
            })?;
            let service_corr = ServiceCorrelationV1 {
                session_id: self.session_id,
                service_request_id,
                document_id: self.document_id,
                base_revision: self.document_revision,
                kind: FamilyServiceKindV1::ResolveNameTargets,
            };
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: service_corr,
                request: FamilyServiceRequestV1::ResolveNameTargets {
                    selected_ids: selected_ids.clone(),
                    names: names.clone(),
                },
            };
            self.next_service_request_id = next_id;
            self.phase = Phase::AwaitService(PendingService {
                request: request.clone(),
                selected_ids,
                names,
                supplied_name,
            });
            Ok(request)
        }

        fn handle_service_reply(
            &mut self,
            correlation: CorrelationV1,
            reply: ServiceReplyV1,
        ) -> Result<StepV1, ErrorV1> {
            let pending = match &self.phase {
                Phase::AwaitService(pending) => pending.clone(),
                Phase::AwaitSelection { .. } | Phase::AwaitName { .. } => {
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
                        "object name session is already complete",
                        false,
                    ));
                }
            };

            let expected_corr = pending.request.correlation;
            if reply.correlation.session_id != expected_corr.session_id
                || reply.correlation.document_id != expected_corr.document_id
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "service reply session_id or document_id does not match pending request",
                    false,
                ));
            }
            if reply.correlation.base_revision != expected_corr.base_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    format!(
                        "service reply base_revision {} does not match pending revision {}",
                        reply.correlation.base_revision, expected_corr.base_revision
                    ),
                    false,
                ));
            }
            if reply.correlation != expected_corr {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "service reply correlation does not match the pending ResolveNameTargets request",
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
                FamilyServiceResultV1::NameTargetsResolved {
                    ordered_ids,
                    current_names,
                } => {
                    if ordered_ids.len() != current_names.len() {
                        return Err(make_error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(correlation),
                            FamilyFieldV1::ServiceReply,
                            "ordered_ids and current_names lengths must match",
                            false,
                        ));
                    }
                    let mut seen_ids = BTreeSet::new();
                    for &id in &ordered_ids {
                        if is_nil_id(id) {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "resolved object_id must be nonnil",
                                false,
                            ));
                        }
                        if !seen_ids.insert(id) {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "resolved ordered_ids must be unique",
                                false,
                            ));
                        }
                    }

                    if !pending.selected_ids.is_empty() {
                        let requested: BTreeSet<ObjectIdV1> =
                            pending.selected_ids.iter().copied().collect();
                        if ordered_ids.iter().any(|id| !requested.contains(id)) {
                            return Err(make_error(
                                ErrorCodeV1::ReplyMismatch,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "resolved IDs include an unrequested object ID",
                                false,
                            ));
                        }
                    }

                    if ordered_ids.is_empty()
                        || (!pending.selected_ids.is_empty()
                            && ordered_ids.len() != pending.selected_ids.len())
                    {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Refused {
                                error: make_error(
                                    ErrorCodeV1::MissingObject,
                                    Some(correlation),
                                    FamilyFieldV1::ServiceReply,
                                    format!(
                                        "{}: target object missing during resolution",
                                        self.operation.command_name()
                                    ),
                                    false,
                                ),
                                terminal: true,
                            },
                        });
                    }

                    let mut expected_operands = Vec::with_capacity(ordered_ids.len());
                    for (&id, resolved_name) in ordered_ids.iter().zip(current_names.iter()) {
                        let Some(&row_idx) = self.document_by_id.get(&id) else {
                            self.last_request_id = correlation.request_id;
                            self.phase = Phase::Closed;
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::Refused {
                                    error: make_error(
                                        ErrorCodeV1::MissingObject,
                                        Some(correlation),
                                        FamilyFieldV1::ServiceReply,
                                        "resolved object ID is absent from command snapshot",
                                        false,
                                    ),
                                    terminal: true,
                                },
                            });
                        };
                        let Some(fact) = self.document_rows.get(row_idx) else {
                            self.last_request_id = correlation.request_id;
                            self.phase = Phase::Closed;
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::Refused {
                                    error: make_error(
                                        ErrorCodeV1::MissingObject,
                                        Some(correlation),
                                        FamilyFieldV1::ServiceReply,
                                        "resolved object row missing from command snapshot",
                                        false,
                                    ),
                                    terminal: true,
                                },
                            });
                        };
                        if &fact.current_name != resolved_name {
                            self.last_request_id = correlation.request_id;
                            self.phase = Phase::Closed;
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::Refused {
                                    error: make_error(
                                        ErrorCodeV1::StaleRevision,
                                        Some(correlation),
                                        FamilyFieldV1::ServiceReply,
                                        "target object name changed between planning snapshot and resolution",
                                        false,
                                    ),
                                    terminal: true,
                                },
                            });
                        }
                        expected_operands.push(fact.operand);
                    }

                    match self.operation {
                        ObjectNameOperationV1::Rename => {
                            if ordered_ids.len() != 1 {
                                self.last_request_id = correlation.request_id;
                                self.phase = Phase::Closed;
                                return Ok(StepV1 {
                                    schema_version: SCHEMA_VERSION_V1,
                                    correlation,
                                    outcome: StepOutcomeV1::Refused {
                                        error: make_error(
                                            ErrorCodeV1::UnsupportedRoute,
                                            Some(correlation),
                                            FamilyFieldV1::ServiceReply,
                                            "Rename requires exactly one resolved target",
                                            false,
                                        ),
                                        terminal: true,
                                    },
                                });
                            }
                            let Some(&target_id) = ordered_ids.first() else {
                                return Err(make_error(
                                    ErrorCodeV1::MissingObject,
                                    Some(correlation),
                                    FamilyFieldV1::ServiceReply,
                                    "Rename resolved no target",
                                    false,
                                ));
                            };
                            let Some(old_name) = current_names.first() else {
                                return Err(make_error(
                                    ErrorCodeV1::MissingObject,
                                    Some(correlation),
                                    FamilyFieldV1::ServiceReply,
                                    "Rename resolved no current name",
                                    false,
                                ));
                            };
                            let new_name = pending.supplied_name;
                            if strip(&new_name).is_empty() {
                                self.last_request_id = correlation.request_id;
                                self.phase = Phase::Closed;
                                return Ok(StepV1 {
                                    schema_version: SCHEMA_VERSION_V1,
                                    correlation,
                                    outcome: StepOutcomeV1::Refused {
                                        error: make_error(
                                            ErrorCodeV1::EmptyRename,
                                            Some(correlation),
                                            FamilyFieldV1::SuppliedName,
                                            "Rename: no new name given",
                                            false,
                                        ),
                                        terminal: true,
                                    },
                                });
                            }
                            let new_lower = new_name.to_lowercase();
                            let has_collision =
                                self.name_index.get(&new_lower).is_some_and(|rows| {
                                    rows.iter().any(|&row_idx| {
                                        self.document_rows
                                            .get(row_idx)
                                            .is_some_and(|fact| fact.operand.object_id != target_id)
                                    })
                                });
                            if has_collision {
                                self.last_request_id = correlation.request_id;
                                self.phase = Phase::Closed;
                                return Ok(StepV1 {
                                    schema_version: SCHEMA_VERSION_V1,
                                    correlation,
                                    outcome: StepOutcomeV1::Refused {
                                        error: make_error(
                                            ErrorCodeV1::DuplicateRenameTarget,
                                            Some(correlation),
                                            FamilyFieldV1::SuppliedName,
                                            format!(
                                                "Rename: refused -- an object is already named {} (names must be unique)",
                                                bounded_name_preview(&new_name)
                                            ),
                                            false,
                                        ),
                                        terminal: true,
                                    },
                                });
                            }

                            let patches = vec![NamePatchV1 {
                                id: target_id,
                                expected_old_name: old_name.clone(),
                                new_name,
                            }];
                            let plan = PlanV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                expected_operands,
                                consume_ids: Vec::new(),
                                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                                family: FamilyPlanV1::ObjectNames {
                                    operation: ObjectNameOperationV1::Rename,
                                    patches,
                                    append_counter: false,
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
                        ObjectNameOperationV1::SetObjectName => {
                            let target_names = compute_set_object_names(
                                &pending.supplied_name,
                                self.append_counter,
                                ordered_ids.len(),
                                correlation,
                            )?;
                            if current_names == target_names {
                                self.last_request_id = correlation.request_id;
                                self.phase = Phase::Closed;
                                return Ok(StepV1 {
                                    schema_version: SCHEMA_VERSION_V1,
                                    correlation,
                                    outcome: StepOutcomeV1::NoChange {
                                        reason: FamilyNoChangeV1::NamesUnchanged,
                                    },
                                });
                            }
                            let mut patches = Vec::with_capacity(ordered_ids.len());
                            for ((&id, old_name), new_name) in ordered_ids
                                .iter()
                                .zip(current_names.iter())
                                .zip(target_names)
                            {
                                patches.push(NamePatchV1 {
                                    id,
                                    expected_old_name: old_name.clone(),
                                    new_name,
                                });
                            }
                            let plan = PlanV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                expected_operands,
                                consume_ids: Vec::new(),
                                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                                family: FamilyPlanV1::ObjectNames {
                                    operation: ObjectNameOperationV1::SetObjectName,
                                    patches,
                                    append_counter: self.append_counter,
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
            }
        }
    }

    fn compute_set_object_names(
        base_name: &str,
        append_counter: bool,
        count: usize,
        correlation: CorrelationV1,
    ) -> Result<Vec<String>, ErrorV1> {
        let mut names = Vec::with_capacity(count);
        let mut payload_bytes: usize = 0;
        if append_counter && !base_name.is_empty() {
            for idx in 1..=count {
                let candidate = format!("{base_name} {idx}");
                validate_text_field(
                    &candidate,
                    &mut payload_bytes,
                    Some(correlation),
                    FamilyFieldV1::Patches,
                )?;
                names.push(candidate);
            }
        } else {
            for _ in 0..count {
                validate_text_field(
                    base_name,
                    &mut payload_bytes,
                    Some(correlation),
                    FamilyFieldV1::Patches,
                )?;
                names.push(base_name.to_string());
            }
        }
        Ok(names)
    }

    fn check_staged_envelope_records(
        id_count: usize,
        name_count: usize,
        action_count: usize,
        correlation: CorrelationV1,
    ) -> Result<(), ErrorV1> {
        let envelope_records = checked_sum(
            &[id_count, name_count, action_count],
            Some(correlation),
            FamilyFieldV1::Selection,
        )?;
        if envelope_records > MAX_TOTAL_RECORDS {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                FamilyFieldV1::Selection,
                format!(
                    "staged selection envelope record count {envelope_records} exceeds V1 limit {MAX_TOTAL_RECORDS}"
                ),
                false,
            ));
        }
        Ok(())
    }

    fn bounded_name_preview(name: &str) -> String {
        const MAX_PREVIEW_BYTES: usize = 256;
        if name.len() <= MAX_PREVIEW_BYTES {
            return format!("{name:?}");
        }
        let mut cutoff = 0usize;
        for (idx, ch) in name.char_indices() {
            let end = idx + ch.len_utf8();
            if end > MAX_PREVIEW_BYTES {
                break;
            }
            cutoff = end;
        }
        let prefix = name.get(..cutoff).unwrap_or("");
        format!("{prefix:?}...")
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

    fn unreachable_handled_earlier(correlation: CorrelationV1) -> Result<StepV1, ErrorV1> {
        Err(make_error(
            ErrorCodeV1::UnsupportedRoute,
            Some(correlation),
            FamilyFieldV1::Input,
            "unexpected internal input state",
            false,
        ))
    }

    fn checked_sum(
        parts: &[usize],
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<usize, ErrorV1> {
        let mut total: usize = 0;
        for &part in parts {
            total = total.checked_add(part).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    field,
                    "record count arithmetic overflow",
                    false,
                )
            })?;
        }
        Ok(total)
    }

    fn count_operand_records(
        operands: &[OperandRefV1],
        correlation: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let components = operands.iter().filter(|op| op.component.is_some()).count();
        checked_sum(
            &[operands.len(), components],
            correlation,
            FamilyFieldV1::Operands,
        )
    }

    fn validate_operands(
        operands: &[OperandRefV1],
        correlation: Option<CorrelationV1>,
        forbid_components: bool,
    ) -> Result<(), ErrorV1> {
        for op in operands {
            if is_nil_id(op.object_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Operands,
                    "operand object_id must be nonnil",
                    false,
                ));
            }
            if let Some(component) = &op.component {
                if is_nil_id(component.owner_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        correlation,
                        FamilyFieldV1::Operands,
                        "operand component owner_id must be nonnil",
                        false,
                    ));
                }
                if forbid_components {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        correlation,
                        FamilyFieldV1::Operands,
                        "object naming does not support sub-object components",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_point(
        point: Point3,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if point.iter().all(|v| v.is_finite()) {
            Ok(())
        } else {
            Err(make_error(
                ErrorCodeV1::NonFinite,
                correlation,
                field,
                "point coordinates must be finite",
                false,
            ))
        }
    }

    fn validate_frame(
        frame: &CPlaneFrameV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        validate_point(frame.origin, correlation, FamilyFieldV1::Frame)?;
        validate_point(frame.x_axis, correlation, FamilyFieldV1::Frame)?;
        validate_point(frame.y_axis, correlation, FamilyFieldV1::Frame)?;
        validate_point(frame.z_axis, correlation, FamilyFieldV1::Frame)?;
        Ok(())
    }

    fn validate_text_field(
        text: &str,
        aggregate_bytes: &mut usize,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        let len = text.len();
        if len > MAX_TEXT_FIELD_BYTES {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                format!("text byte length {len} exceeds V1 text limit {MAX_TEXT_FIELD_BYTES}"),
                false,
            ));
        }
        let next = aggregate_bytes.checked_add(len).ok_or_else(|| {
            make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                "aggregate payload byte length overflowed",
                false,
            )
        })?;
        if next > MAX_AGGREGATE_PAYLOAD_BYTES {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                format!(
                    "aggregate payload byte length {next} exceeds V1 limit {MAX_AGGREGATE_PAYLOAD_BYTES}"
                ),
                false,
            ));
        }
        *aggregate_bytes = next;
        Ok(())
    }

    fn validate_event_value(
        value: &EventValueV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        match value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::AppendCounter(_)
                | ParsedInputV1::ConfirmSelection => Ok(()),
                ParsedInputV1::Point(point) => {
                    validate_point(*point, correlation, FamilyFieldV1::Input)
                }
                ParsedInputV1::Scalar(val) => {
                    if val.is_finite() {
                        Ok(())
                    } else {
                        Err(make_error(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Input,
                            "scalar value must be finite",
                            false,
                        ))
                    }
                }
                ParsedInputV1::Text(text) | ParsedInputV1::SuppliedName(text) => {
                    let mut aggregate = 0usize;
                    validate_text_field(text, &mut aggregate, correlation, FamilyFieldV1::Input)
                }
                ParsedInputV1::Select(operands) => {
                    let count = count_operand_records(operands, correlation)?;
                    if count > MAX_TOTAL_RECORDS {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Operands,
                            format!(
                                "select operand record count {count} exceeds V1 limit {MAX_TOTAL_RECORDS}"
                            ),
                            false,
                        ));
                    }
                    validate_operands(operands, correlation, true)
                }
                ParsedInputV1::ObjectSelection(selection) => match selection {
                    ObjectSelectionV1::Ids(ids) => {
                        if ids.len() > MAX_TOTAL_RECORDS {
                            return Err(make_error(
                                ErrorCodeV1::LimitExceeded,
                                correlation,
                                FamilyFieldV1::Selection,
                                format!(
                                    "object selection ID count {} exceeds V1 limit {MAX_TOTAL_RECORDS}",
                                    ids.len()
                                ),
                                false,
                            ));
                        }
                        for &id in ids {
                            if is_nil_id(id) {
                                return Err(make_error(
                                    ErrorCodeV1::InvalidIdentity,
                                    correlation,
                                    FamilyFieldV1::Selection,
                                    "object selection ID must be nonnil",
                                    false,
                                ));
                            }
                        }
                        Ok(())
                    }
                    ObjectSelectionV1::Names(names) => {
                        if names.len() > MAX_TOTAL_RECORDS {
                            return Err(make_error(
                                ErrorCodeV1::LimitExceeded,
                                correlation,
                                FamilyFieldV1::Selection,
                                format!(
                                    "object selection name count {} exceeds V1 limit {MAX_TOTAL_RECORDS}",
                                    names.len()
                                ),
                                false,
                            ));
                        }
                        let mut aggregate = 0usize;
                        for name in names {
                            validate_text_field(
                                name,
                                &mut aggregate,
                                correlation,
                                FamilyFieldV1::Selection,
                            )?;
                        }
                        Ok(())
                    }
                },
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION_V1 {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedVersion,
                        correlation,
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
                        correlation,
                        FamilyFieldV1::ServiceReply,
                        "service reply correlation requires nonzero session_id, nonzero service_request_id, and nonnil document_id",
                        false,
                    ));
                }
                match &reply.result {
                    FamilyServiceResultV1::NameTargetsResolved {
                        ordered_ids,
                        current_names,
                    } => {
                        let total = checked_sum(
                            &[ordered_ids.len(), current_names.len()],
                            correlation,
                            FamilyFieldV1::ServiceReply,
                        )?;
                        if total > MAX_TOTAL_RECORDS {
                            return Err(make_error(
                                ErrorCodeV1::LimitExceeded,
                                correlation,
                                FamilyFieldV1::ServiceReply,
                                format!(
                                    "service reply record count {total} exceeds V1 limit {MAX_TOTAL_RECORDS}"
                                ),
                                false,
                            ));
                        }
                        let mut aggregate = 0usize;
                        for name in current_names {
                            validate_text_field(
                                name,
                                &mut aggregate,
                                correlation,
                                FamilyFieldV1::ServiceReply,
                            )?;
                        }
                        Ok(())
                    }
                    FamilyServiceResultV1::NamedRefusal { error } => {
                        if error.schema_version != SCHEMA_VERSION_V1 {
                            return Err(make_error(
                                ErrorCodeV1::UnsupportedVersion,
                                correlation,
                                FamilyFieldV1::ServiceReply,
                                format!(
                                    "unsupported NamedRefusal ErrorV1 schema_version {}; expected {}",
                                    error.schema_version, SCHEMA_VERSION_V1
                                ),
                                false,
                            ));
                        }
                        let mut aggregate = 0usize;
                        validate_text_field(
                            &error.diagnostic,
                            &mut aggregate,
                            correlation,
                            FamilyFieldV1::ServiceReply,
                        )
                    }
                }
            }
        }
    }
}
