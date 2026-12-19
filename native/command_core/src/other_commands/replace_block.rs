// SPDX-License-Identifier: GPL-3.0-or-later

//! Offline V1 command-state and planning session for `ReplaceBlock` (`#998`).
//!
//! Public source authority: `docs/gaps.md` and Issue `#998` (`ReplaceBlock`:
//! swap which block definition selected instances refer to, keeping each
//! instance's object ID and transform bit-for-bit).
//! Compatibility choices not settled by an existing host command are marked `OURS:`.
//!
//! # Honest Activation Boundary
//!
//! This module is an **offline Rust library foundation** under
//! `other_commands::replace_block::v1`. Because `ReplaceBlock` is not yet in
//! `catalog::BASE` / `narwhal3d/commands.py`, production `CommandId` and
//! `catalog::NATIVE` registration remain deferred until host block-table wiring
//! is activated. It does not touch Python, analytic masters, or geometry.

/// Version 1 offline Rust contract for `ReplaceBlock`.
pub mod v1 {
    use crate::protocol::{strip, Descriptor, OptionKind, OptionSpec, StepKind, Value};
    use std::collections::{BTreeMap, BTreeSet, VecDeque};
    use std::sync::Arc;

    /// Required V1 schema version for all envelopes, steps, plans, and errors.
    pub const SCHEMA_VERSION: u32 = 1;

    /// OURS: maximum total records across nested operand, fact, patch, and action lists.
    pub const MAX_RECORDS: usize = 65_536;

    /// OURS: maximum planned output instance patches emitted by one [`PlanV1`].
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS: maximum UTF-8 byte length for any single text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;

    /// OURS: maximum aggregate UTF-8/blob/token payload bytes across one envelope.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    /// OURS: prompt text for selecting block instances to replace.
    pub const PROMPT_SELECT_INSTANCES: &str = "Select block instances to replace:";

    /// OURS: prompt text for `All=Yes|No` when sibling instances exist.
    pub const PROMPT_ASK_ALL: &str =
        "Replace all instances of the selected block(s)? (Yes/No) <No>:";

    /// OURS: prompt text for picking a replacement instance or choosing `List`.
    pub const PROMPT_PICK_REPLACEMENT: &str = "Select replacement block instance (or List):";

    /// OURS: prompt text for entering a replacement definition name after `List`.
    pub const PROMPT_CHOOSE_DEFINITION_NAME: &str = "Block definition name to replace with:";

    /// Three-dimensional point or vector in model coordinates.
    pub type Point3 = [f64; 3];

    /// Non-nil 16-byte stable object identifier.
    pub type ObjectIdV1 = [u8; 16];

    /// Non-nil 16-byte stable block definition identifier.
    pub type BlockDefinitionIdV1 = [u8; 16];

    /// 4x4 homogeneous transform matrix preserved bit-for-bit by `ReplaceBlock`.
    pub type TransformMatrixV1 = [f64; 16];

    const NIL_ID: [u8; 16] = [0u8; 16];

    /// Session-local identity for one event.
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

    /// Stable sub-object reference preserving owner identity and revision.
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

    impl CPlaneFrameV1 {
        /// Returns `true` when all frame coordinates are finite.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|value| value.is_finite())
        }
    }

    /// Visibility and lock mode of a document object.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ObjectModeV1 {
        Normal,
        Hidden,
        Locked,
    }

    /// Authoritative immutable block definition snapshot row.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct BlockDefinitionFactV1 {
        pub id: BlockDefinitionIdV1,
        pub name: String,
    }

    /// Authoritative immutable block instance snapshot row in document order.
    #[derive(Clone, Debug, PartialEq)]
    pub struct BlockInstanceFactV1 {
        pub operand: OperandRefV1,
        pub definition_id: BlockDefinitionIdV1,
        pub transform: TransformMatrixV1,
        pub mode: ObjectModeV1,
        /// Enclosing definition ID if this instance is nested inside another definition.
        pub owner_definition_id: Option<BlockDefinitionIdV1>,
    }

    /// Family-specific initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub definitions: Vec<BlockDefinitionFactV1>,
        pub instances: Vec<BlockInstanceFactV1>,
        pub non_instances: Vec<OperandRefV1>,
        pub preselected_ids: Vec<ObjectIdV1>,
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

    /// Parsed interactive user input accepted by [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        SelectIds(Vec<ObjectIdV1>),
        ConfirmSelection,
        All(bool),
        List,
        PickReplacementInstance(ObjectIdV1),
        ChooseDefinitionName(String),
    }

    /// Versioned service reply placeholder (this command resolves synchronously over `InputV1`).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
    }

    /// Event payload distinguishing parsed input from an unexpected service reply.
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

    /// Prompt stage snapshot returned while awaiting interactive input.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectInstances {
            staged_ids: Vec<ObjectIdV1>,
        },
        AskAll {
            selected_ids: Vec<ObjectIdV1>,
            sibling_count: usize,
        },
        PickReplacement {
            target_ids: Vec<ObjectIdV1>,
            include_all: bool,
            has_other_instances: bool,
        },
        ChooseDefinitionName {
            target_ids: Vec<ObjectIdV1>,
            include_all: bool,
            available_names: Vec<String>,
        },
    }

    impl FamilyPromptV1 {
        /// Prompt label for UI presentation.
        pub const fn text(&self) -> &'static str {
            match self {
                Self::SelectInstances { .. } => PROMPT_SELECT_INSTANCES,
                Self::AskAll { .. } => PROMPT_ASK_ALL,
                Self::PickReplacement { .. } => PROMPT_PICK_REPLACEMENT,
                Self::ChooseDefinitionName { .. } => PROMPT_CHOOSE_DEFINITION_NAME,
            }
        }
    }

    /// Declared session actions offered at the current prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        ConfirmSelection,
        AllYes,
        AllNo,
        List,
        Cancel,
    }

    /// No-change completion reasons (no plan emitted, zero Undo record).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        AlreadyTargetDefinition,
    }

    /// Document history intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Single instance definition-swap patch with bit-exact transform preservation.
    #[derive(Clone, Debug, PartialEq)]
    pub struct BlockInstancePatchV1 {
        pub instance_id: ObjectIdV1,
        pub expected_old_definition_id: BlockDefinitionIdV1,
        pub new_definition_id: BlockDefinitionIdV1,
        pub preserved_transform: TransformMatrixV1,
        pub mode: ObjectModeV1,
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        ReplaceBlock {
            target_definition_id: BlockDefinitionIdV1,
            include_all: bool,
            patches: Vec<BlockInstancePatchV1>,
        },
    }

    /// Immutable versioned execution intent. Never mutates the document directly.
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
        /// Validates schema version, identity, non-deletion, resource bounds,
        /// operand matching, and bit-exact transform invariants for this plan.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported PlanV1 schema_version {}; expected {}",
                        self.schema_version, SCHEMA_VERSION
                    ),
                    false,
                ));
            }
            validate_correlation(&self.correlation)?;
            if !self.consume_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "ReplaceBlock patches update definition references in place and must have empty consume_ids",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "ReplaceBlock plan requires ExistingSingleRecordOnApply history intent",
                    false,
                ));
            }
            validate_selection_operands(&self.expected_operands, corr)?;

            let FamilyPlanV1::ReplaceBlock {
                target_definition_id,
                include_all: _,
                patches,
            } = &self.family;

            if is_nil_id(*target_definition_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::TargetDefinition,
                    "target_definition_id must be non-nil",
                    false,
                ));
            }
            if patches.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::EmptySelection,
                    corr,
                    FamilyFieldV1::Patches,
                    "ReplaceBlock plan must contain at least one instance patch",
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
            if total_records > MAX_RECORDS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    format!("plan record count {total_records} exceeds V1 limit {MAX_RECORDS}"),
                    false,
                ));
            }

            let mut seen_patch_ids = BTreeSet::new();
            for patch in patches {
                if is_nil_id(patch.instance_id)
                    || is_nil_id(patch.expected_old_definition_id)
                    || is_nil_id(patch.new_definition_id)
                {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Patches,
                        "patch instance and definition IDs must be non-nil",
                        false,
                    ));
                }
                if !seen_patch_ids.insert(patch.instance_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Patches,
                        "patch instance IDs must be unique",
                        false,
                    ));
                }
                if patch.new_definition_id != *target_definition_id {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::Patches,
                        "patch new_definition_id must match target_definition_id",
                        false,
                    ));
                }
                if patch.expected_old_definition_id == patch.new_definition_id {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::Patches,
                        "no-op patch must not be emitted in ReplaceBlock plan",
                        false,
                    ));
                }
                if !patch.preserved_transform.iter().all(|v| v.is_finite()) {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Patches,
                        "patch preserved_transform contains non-finite values",
                        false,
                    ));
                }
            }

            let patch_ids: Vec<ObjectIdV1> = patches.iter().map(|p| p.instance_id).collect();
            let operand_ids: Vec<ObjectIdV1> =
                self.expected_operands.iter().map(|o| o.object_id).collect();
            if patch_ids != operand_ids {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "expected_operands must match ordered patch instance IDs",
                    false,
                ));
            }

            Ok(())
        }

        /// Verifies live document identity, revision, instance state, bit-exact
        /// transform invariance, and acyclicity before applying this plan.
        pub fn verify_preconditions(
            &self,
            live_document_id: [u8; 16],
            live_revision: u64,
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

            let mut live_by_id: BTreeMap<ObjectIdV1, &BlockInstanceFactV1> = BTreeMap::new();
            for inst in live_instances {
                live_by_id.insert(inst.operand.object_id, inst);
            }

            let FamilyPlanV1::ReplaceBlock {
                target_definition_id,
                include_all,
                patches,
            } = &self.family;

            let mut patched_ids = BTreeSet::new();
            let mut expected_old_defs = BTreeSet::new();
            for (expected_op, patch) in self.expected_operands.iter().zip(patches.iter()) {
                let Some(live) = live_by_id.get(&patch.instance_id) else {
                    return Err(make_error(
                        ErrorCodeV1::UnknownObject,
                        corr,
                        FamilyFieldV1::Patches,
                        "target block instance is no longer present in the live document",
                        false,
                    ));
                };
                validate_selection_operands(&[live.operand], corr)?;
                if live.operand.revision != expected_op.revision {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Operands,
                        "target block instance revision changed before acknowledgement",
                        false,
                    ));
                }
                if live.definition_id != patch.expected_old_definition_id {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Patches,
                        "target block instance definition changed before acknowledgement",
                        false,
                    ));
                }
                if !transforms_bit_equal(&live.transform, &patch.preserved_transform) {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Patches,
                        "target block instance transform changed before acknowledgement",
                        false,
                    ));
                }
                if live.mode != patch.mode {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Patches,
                        "target block instance mode changed before acknowledgement",
                        false,
                    ));
                }
                expected_old_defs.insert(patch.expected_old_definition_id);
                patched_ids.insert(patch.instance_id);
            }

            if *include_all
                && live_instances.iter().any(|live| {
                    !patched_ids.contains(&live.operand.object_id)
                        && expected_old_defs.contains(&live.definition_id)
                })
            {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    corr,
                    FamilyFieldV1::Instances,
                    "new instance of a target block definition appeared before acknowledgement",
                    false,
                ));
            }

            if would_create_cycle(live_instances, &patched_ids, *target_definition_id) {
                return Err(make_error(
                    ErrorCodeV1::NestingCycle,
                    corr,
                    FamilyFieldV1::TargetDefinition,
                    "ReplaceBlock: replacement would create a block nesting cycle",
                    false,
                ));
            }

            Ok(())
        }
    }

    /// Typed error codes for structural, correlation, and `ReplaceBlock` refusals.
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
        UnknownObject,
        NotABlockInstance,
        UnknownDefinition,
        UnknownDefinitionName,
        NestingCycle,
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
        NonInstances,
        PreselectedIds,
        Selection,
        OptionAll,
        TargetDefinition,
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

    /// Typed outcome of [`Session::begin`] or [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)]
    pub enum StepOutcomeV1 {
        AwaitInput {
            prompt: FamilyPromptV1,
            diagnostic: Option<ErrorV1>,
            actions: Vec<ActionV1>,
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

    /// Versioned step result returned by [`Session::begin`] and [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    #[derive(Clone, Debug, PartialEq)]
    enum Phase {
        SelectInstances {
            staged_ids: Vec<ObjectIdV1>,
        },
        AskAll {
            selected_ids: Vec<ObjectIdV1>,
            sibling_count: usize,
        },
        PickReplacement {
            selected_ids: Vec<ObjectIdV1>,
            include_all: bool,
            has_other_instances: bool,
        },
        ChooseDefinitionName {
            selected_ids: Vec<ObjectIdV1>,
            include_all: bool,
        },
        Closed,
    }

    #[derive(Clone, Debug, PartialEq)]
    struct Snapshot {
        definitions: BTreeMap<BlockDefinitionIdV1, String>,
        names_to_ids: BTreeMap<String, BlockDefinitionIdV1>,
        instances_in_order: Vec<BlockInstanceFactV1>,
        instance_index: BTreeMap<ObjectIdV1, usize>,
        non_instances: BTreeSet<ObjectIdV1>,
        operand_revisions: BTreeMap<ObjectIdV1, u64>,
    }

    /// Independent offline state machine for `ReplaceBlock`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        snapshot: Arc<Snapshot>,
        phase: Phase,
    }

    impl Session {
        /// Builds the matching `protocol::Descriptor` for `ReplaceBlock`.
        pub fn descriptor() -> Descriptor {
            Descriptor {
                name: "ReplaceBlock".to_owned(),
                steps: vec![
                    (PROMPT_SELECT_INSTANCES.to_owned(), StepKind::ObjectsMulti),
                    (PROMPT_PICK_REPLACEMENT.to_owned(), StepKind::Objects),
                ],
                variable_points: false,
                options: vec![
                    OptionSpec {
                        name: "All".to_owned(),
                        kind: OptionKind::Toggle,
                        default: Some(Value::Bool(false)),
                    },
                    OptionSpec {
                        name: "List".to_owned(),
                        kind: OptionKind::Mode,
                        default: None,
                    },
                ],
                preselect_names: 1,
                cancel_on_empty_set: true,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }
        }

        /// Validates the initial snapshot and starts either at `SelectInstances`,
        /// `AskAll` (when preselected instances have sibling instances of the same
        /// definition), or `PickReplacement` (when preselected instances have no siblings).
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let corr = Some(input.correlation);
            if input.schema_version != SCHEMA_VERSION {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported InputV1 schema_version {}; expected {}",
                        input.schema_version, SCHEMA_VERSION
                    ),
                    false,
                ));
            }
            validate_correlation(&input.correlation)?;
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
                        "input frame contains non-finite coordinates",
                        false,
                    ));
                }
            }

            let operand_records = count_operand_records(&input.operands, corr)?;
            let non_inst_records = count_operand_records(&input.family.non_instances, corr)?;
            let inst_records = count_instance_records(&input.family.instances, corr)?;
            let total_records = checked_sum(
                &[
                    operand_records,
                    non_inst_records,
                    input.family.definitions.len(),
                    inst_records,
                    input.family.preselected_ids.len(),
                ],
                corr,
                FamilyFieldV1::Input,
            )?;
            if total_records > MAX_RECORDS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Input,
                    format!("input record count {total_records} exceeds V1 limit {MAX_RECORDS}"),
                    false,
                ));
            }

            validate_operands(&input.operands, corr)?;
            validate_operands(&input.family.non_instances, corr)?;

            let mut definitions = BTreeMap::new();
            let mut names_to_ids = BTreeMap::new();
            let mut payload_bytes: usize = 0;

            for def in &input.family.definitions {
                if is_nil_id(def.id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Definitions,
                        "block definition ID must be non-nil",
                        false,
                    ));
                }
                let trimmed = strip(&def.name);
                if trimmed.is_empty() {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Definitions,
                        "block definition name must be non-empty",
                        false,
                    ));
                }
                validate_text_field(
                    &def.name,
                    &mut payload_bytes,
                    corr,
                    FamilyFieldV1::Definitions,
                )?;
                if definitions.insert(def.id, trimmed.to_owned()).is_some() {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Definitions,
                        "duplicate block definition ID in input",
                        false,
                    ));
                }
                let lowered = trimmed.to_lowercase();
                if names_to_ids.insert(lowered, def.id).is_some() {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Definitions,
                        "duplicate block definition name in input",
                        false,
                    ));
                }
            }

            let mut non_instances = BTreeSet::new();
            let mut operand_revisions = BTreeMap::new();
            for op in &input.family.non_instances {
                if !non_instances.insert(op.object_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::NonInstances,
                        "duplicate object ID in non_instances",
                        false,
                    ));
                }
                operand_revisions.insert(op.object_id, op.revision);
            }

            let mut instances_in_order = Vec::with_capacity(input.family.instances.len());
            let mut instance_index = BTreeMap::new();
            for (idx, inst) in input.family.instances.iter().enumerate() {
                validate_selection_operands(&[inst.operand], corr)?;
                if is_nil_id(inst.definition_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Instances,
                        "instance definition_id must be non-nil",
                        false,
                    ));
                }
                if !definitions.contains_key(&inst.definition_id) {
                    return Err(make_error(
                        ErrorCodeV1::UnknownDefinition,
                        corr,
                        FamilyFieldV1::Instances,
                        "instance references an unknown block definition",
                        false,
                    ));
                }
                if let Some(owner_id) = inst.owner_definition_id {
                    if is_nil_id(owner_id) {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Instances,
                            "instance owner_definition_id must be non-nil",
                            false,
                        ));
                    }
                    if !definitions.contains_key(&owner_id) {
                        return Err(make_error(
                            ErrorCodeV1::UnknownDefinition,
                            corr,
                            FamilyFieldV1::Instances,
                            "instance owner_definition_id references an unknown block definition",
                            false,
                        ));
                    }
                }
                if !inst.transform.iter().all(|value| value.is_finite()) {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Instances,
                        "instance transform contains non-finite values",
                        false,
                    ));
                }
                if non_instances.contains(&inst.operand.object_id)
                    || instance_index.insert(inst.operand.object_id, idx).is_some()
                {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Instances,
                        "duplicate object ID across instances and non_instances",
                        false,
                    ));
                }
                operand_revisions.insert(inst.operand.object_id, inst.operand.revision);
                instances_in_order.push(inst.clone());
            }

            for op in &input.operands {
                if let Some(&known_rev) = operand_revisions.get(&op.object_id) {
                    if known_rev != op.revision {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::Operands,
                            "input operand revision disagrees with snapshot object revision",
                            false,
                        ));
                    }
                }
            }

            for &pre_id in &input.family.preselected_ids {
                if is_nil_id(pre_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::PreselectedIds,
                        "preselected object ID must be non-nil",
                        false,
                    ));
                }
            }

            if Self::descriptor().validate().is_err() {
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
                snapshot: Arc::new(Snapshot {
                    definitions,
                    names_to_ids,
                    instances_in_order,
                    instance_index,
                    non_instances,
                    operand_revisions,
                }),
                phase: Phase::SelectInstances {
                    staged_ids: Vec::new(),
                },
            };

            if !input.family.preselected_ids.is_empty() {
                match session.validate_instance_ids(&input.family.preselected_ids, corr) {
                    Ok(selected_ids) => {
                        let outcome = session.advance_after_selection(selected_ids);
                        return Ok((
                            session,
                            StepV1 {
                                schema_version: SCHEMA_VERSION,
                                correlation: input.correlation,
                                outcome,
                            },
                        ));
                    }
                    Err(error) => {
                        session.phase = Phase::Closed;
                        return Ok((
                            session,
                            StepV1 {
                                schema_version: SCHEMA_VERSION,
                                correlation: input.correlation,
                                outcome: StepOutcomeV1::Refused {
                                    error,
                                    terminal: true,
                                },
                            },
                        ));
                    }
                }
            }

            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation: input.correlation,
                outcome: session.current_await_input(None),
            };
            Ok((session, step))
        }

        /// Progresses the session by one event. On `Err`, session state and
        /// request watermark remain unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if matches!(self.phase, Phase::Closed) {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Session,
                    "ReplaceBlock: session is already complete",
                    false,
                ));
            }

            let corr = Some(event.correlation);
            if event.schema_version != SCHEMA_VERSION {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported EventV1 schema_version {}; expected {}",
                        event.schema_version, SCHEMA_VERSION
                    ),
                    false,
                ));
            }

            validate_event_bounds(&event)?;
            self.admit(&event.correlation)?;

            let mut next = Self {
                session_id: self.session_id,
                document_id: self.document_id,
                document_revision: self.document_revision,
                last_request_id: event.correlation.request_id,
                snapshot: Arc::clone(&self.snapshot),
                phase: self.phase.clone(),
            };

            let outcome = match event.value {
                EventValueV1::ServiceReply(_) => {
                    return Err(make_error(
                        ErrorCodeV1::UnexpectedService,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "ReplaceBlock: no service request is pending",
                        false,
                    ));
                }
                EventValueV1::Parsed(parsed) => next.handle_parsed(event.correlation, parsed)?,
            };

            self.last_request_id = next.last_request_id;
            self.phase = next.phase;
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation: event.correlation,
                outcome,
            })
        }

        /// Returns `true` once the session has closed.
        pub fn is_closed(&self) -> bool {
            matches!(self.phase, Phase::Closed)
        }

        /// Returns the prompt the session is currently waiting on, if any.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match &self.phase {
                Phase::SelectInstances { staged_ids } => Some(FamilyPromptV1::SelectInstances {
                    staged_ids: staged_ids.clone(),
                }),
                Phase::AskAll {
                    selected_ids,
                    sibling_count,
                } => Some(FamilyPromptV1::AskAll {
                    selected_ids: selected_ids.clone(),
                    sibling_count: *sibling_count,
                }),
                Phase::PickReplacement {
                    selected_ids,
                    include_all,
                    has_other_instances,
                } => Some(FamilyPromptV1::PickReplacement {
                    target_ids: self.effective_target_ids(selected_ids, *include_all),
                    include_all: *include_all,
                    has_other_instances: *has_other_instances,
                }),
                Phase::ChooseDefinitionName {
                    selected_ids,
                    include_all,
                } => Some(FamilyPromptV1::ChooseDefinitionName {
                    target_ids: self.effective_target_ids(selected_ids, *include_all),
                    include_all: *include_all,
                    available_names: self.sorted_definition_names(),
                }),
                Phase::Closed => None,
            }
        }

        /// Returns the last accepted event correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.last_correlation()
        }

        fn last_correlation(&self) -> CorrelationV1 {
            CorrelationV1 {
                session_id: self.session_id,
                request_id: self.last_request_id,
                document_id: self.document_id,
                document_revision: self.document_revision,
            }
        }

        fn admit(&self, correlation: &CorrelationV1) -> Result<(), ErrorV1> {
            let corr = Some(*correlation);
            if correlation.session_id == 0
                || is_nil_id(correlation.document_id)
                || correlation.session_id != self.session_id
                || correlation.document_id != self.document_id
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "event correlation does not match this session or document",
                    false,
                ));
            }
            if correlation.document_revision != self.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "event document_revision {} does not match session revision {}",
                        correlation.document_revision, self.document_revision
                    ),
                    false,
                ));
            }
            let expected = self.last_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Correlation,
                    "request_id counter overflow",
                    false,
                )
            })?;
            if correlation.request_id <= self.last_request_id {
                return Err(make_error(
                    ErrorCodeV1::DuplicateRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    "duplicate or already-accepted request_id",
                    false,
                ));
            }
            if correlation.request_id != expected {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "expected consecutive request_id {expected}, got {}",
                        correlation.request_id
                    ),
                    false,
                ));
            }
            Ok(())
        }

        fn handle_parsed(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if matches!(parsed, ParsedInputV1::Cancel) {
                self.phase = Phase::Closed;
                return Ok(StepOutcomeV1::Cancelled);
            }

            let phase = self.phase.clone();
            match phase {
                Phase::SelectInstances { mut staged_ids } => {
                    self.handle_select_instances(correlation, &mut staged_ids, parsed)
                }
                Phase::AskAll {
                    selected_ids,
                    sibling_count: _,
                } => self.handle_ask_all(correlation, selected_ids, parsed),
                Phase::PickReplacement {
                    selected_ids,
                    include_all,
                    has_other_instances,
                } => self.handle_pick_replacement(
                    correlation,
                    selected_ids,
                    include_all,
                    has_other_instances,
                    parsed,
                ),
                Phase::ChooseDefinitionName {
                    selected_ids,
                    include_all,
                } => self.handle_choose_name(correlation, selected_ids, include_all, parsed),
                Phase::Closed => Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(correlation),
                    FamilyFieldV1::Session,
                    "ReplaceBlock: session is already complete",
                    false,
                )),
            }
        }

        fn handle_select_instances(
            &mut self,
            correlation: CorrelationV1,
            staged_ids: &mut Vec<ObjectIdV1>,
            parsed: ParsedInputV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let corr = Some(correlation);
            match parsed {
                ParsedInputV1::Enter => {
                    if staged_ids.is_empty() {
                        self.phase = Phase::Closed;
                        return Ok(StepOutcomeV1::Cancelled);
                    }
                    let selected = staged_ids.clone();
                    Ok(self.advance_after_selection(selected))
                }
                ParsedInputV1::ConfirmSelection => {
                    if staged_ids.is_empty() {
                        let diagnostic = make_error(
                            ErrorCodeV1::EmptySelection,
                            corr,
                            FamilyFieldV1::Selection,
                            "ReplaceBlock: select at least one block instance",
                            true,
                        );
                        return Ok(self.current_await_input(Some(diagnostic)));
                    }
                    let selected = staged_ids.clone();
                    Ok(self.advance_after_selection(selected))
                }
                ParsedInputV1::Select(operands) => {
                    self.check_operand_revisions(&operands, corr)?;
                    let ids: Vec<ObjectIdV1> = operands.iter().map(|op| op.object_id).collect();
                    self.stage_selected_instances(correlation, staged_ids, &ids)
                }
                ParsedInputV1::SelectIds(ids) => {
                    self.stage_selected_instances(correlation, staged_ids, &ids)
                }
                ParsedInputV1::Point(_)
                | ParsedInputV1::Scalar(_)
                | ParsedInputV1::Text(_)
                | ParsedInputV1::All(_)
                | ParsedInputV1::List
                | ParsedInputV1::PickReplacementInstance(_)
                | ParsedInputV1::ChooseDefinitionName(_) => {
                    let diagnostic = make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::Input,
                        "ReplaceBlock: select block instances, ConfirmSelection/Enter, or Cancel",
                        true,
                    );
                    Ok(self.current_await_input(Some(diagnostic)))
                }
                ParsedInputV1::Cancel => {
                    self.phase = Phase::Closed;
                    Ok(StepOutcomeV1::Cancelled)
                }
            }
        }

        fn stage_selected_instances(
            &mut self,
            correlation: CorrelationV1,
            staged_ids: &mut Vec<ObjectIdV1>,
            candidate_ids: &[ObjectIdV1],
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let corr = Some(correlation);
            if candidate_ids.is_empty() {
                let diagnostic = make_error(
                    ErrorCodeV1::EmptySelection,
                    corr,
                    FamilyFieldV1::Selection,
                    "ReplaceBlock: selection contained no objects",
                    true,
                );
                return Ok(self.current_await_input(Some(diagnostic)));
            }
            match self.validate_instance_ids(candidate_ids, corr) {
                Ok(valid_ids) => {
                    let mut seen: BTreeSet<ObjectIdV1> = staged_ids.iter().copied().collect();
                    for id in valid_ids {
                        if seen.insert(id) {
                            staged_ids.push(id);
                        }
                    }
                    self.phase = Phase::SelectInstances {
                        staged_ids: staged_ids.clone(),
                    };
                    Ok(self.current_await_input(None))
                }
                Err(error) => Ok(StepOutcomeV1::Refused {
                    error,
                    terminal: false,
                }),
            }
        }

        fn handle_ask_all(
            &mut self,
            correlation: CorrelationV1,
            selected_ids: Vec<ObjectIdV1>,
            parsed: ParsedInputV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let corr = Some(correlation);
            let include_all = match parsed {
                ParsedInputV1::All(choice) => choice,
                ParsedInputV1::Enter => false,
                ParsedInputV1::Text(ref raw) => {
                    let word = strip(raw);
                    if word.eq_ignore_ascii_case("yes")
                        || word.eq_ignore_ascii_case("y")
                        || word.eq_ignore_ascii_case("all=yes")
                    {
                        true
                    } else if word.eq_ignore_ascii_case("no")
                        || word.eq_ignore_ascii_case("n")
                        || word.eq_ignore_ascii_case("all=no")
                    {
                        false
                    } else {
                        let diagnostic = make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::OptionAll,
                            "ReplaceBlock: answer Yes or No for All",
                            true,
                        );
                        return Ok(self.current_await_input(Some(diagnostic)));
                    }
                }
                _ => {
                    let diagnostic = make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::OptionAll,
                        "ReplaceBlock: answer Yes or No for All, or Cancel",
                        true,
                    );
                    return Ok(self.current_await_input(Some(diagnostic)));
                }
            };

            self.phase = Phase::PickReplacement {
                selected_ids,
                include_all,
                has_other_instances: true,
            };
            Ok(self.current_await_input(None))
        }

        fn handle_pick_replacement(
            &mut self,
            correlation: CorrelationV1,
            selected_ids: Vec<ObjectIdV1>,
            include_all: bool,
            has_other_instances: bool,
            parsed: ParsedInputV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let corr = Some(correlation);
            match parsed {
                ParsedInputV1::Enter => {
                    self.phase = Phase::Closed;
                    Ok(StepOutcomeV1::Cancelled)
                }
                ParsedInputV1::List => {
                    self.phase = Phase::ChooseDefinitionName {
                        selected_ids,
                        include_all,
                    };
                    Ok(self.current_await_input(None))
                }
                ParsedInputV1::Text(ref raw) => {
                    let word = strip(raw);
                    if word.eq_ignore_ascii_case("list") || word.eq_ignore_ascii_case("l") {
                        self.phase = Phase::ChooseDefinitionName {
                            selected_ids,
                            include_all,
                        };
                        Ok(self.current_await_input(None))
                    } else if word.eq_ignore_ascii_case("all=yes") && has_other_instances {
                        self.phase = Phase::PickReplacement {
                            selected_ids,
                            include_all: true,
                            has_other_instances,
                        };
                        Ok(self.current_await_input(None))
                    } else if word.eq_ignore_ascii_case("all=no") && has_other_instances {
                        self.phase = Phase::PickReplacement {
                            selected_ids,
                            include_all: false,
                            has_other_instances,
                        };
                        Ok(self.current_await_input(None))
                    } else {
                        let diagnostic = make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Input,
                            "ReplaceBlock: pick a replacement instance or choose List",
                            true,
                        );
                        Ok(self.current_await_input(Some(diagnostic)))
                    }
                }
                ParsedInputV1::All(choice) => {
                    if !has_other_instances {
                        let diagnostic = make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::OptionAll,
                            "ReplaceBlock: no other instances of the selected block(s) exist",
                            true,
                        );
                        return Ok(self.current_await_input(Some(diagnostic)));
                    }
                    self.phase = Phase::PickReplacement {
                        selected_ids,
                        include_all: choice,
                        has_other_instances,
                    };
                    Ok(self.current_await_input(None))
                }
                ParsedInputV1::PickReplacementInstance(id) => {
                    self.resolve_picked_instance(correlation, &selected_ids, include_all, id)
                }
                ParsedInputV1::Select(operands) => {
                    self.check_operand_revisions(&operands, corr)?;
                    let Some(first) = operands.first() else {
                        let diagnostic = make_error(
                            ErrorCodeV1::EmptySelection,
                            corr,
                            FamilyFieldV1::Selection,
                            "ReplaceBlock: pick one replacement block instance",
                            true,
                        );
                        return Ok(self.current_await_input(Some(diagnostic)));
                    };
                    if operands.len() != 1 {
                        return Ok(StepOutcomeV1::Refused {
                            error: make_error(
                                ErrorCodeV1::UnsupportedRoute,
                                corr,
                                FamilyFieldV1::Selection,
                                "ReplaceBlock: pick exactly one replacement block instance",
                                false,
                            ),
                            terminal: false,
                        });
                    }
                    self.resolve_picked_instance(
                        correlation,
                        &selected_ids,
                        include_all,
                        first.object_id,
                    )
                }
                ParsedInputV1::SelectIds(ids) => {
                    let Some(first) = ids.first().copied() else {
                        let diagnostic = make_error(
                            ErrorCodeV1::EmptySelection,
                            corr,
                            FamilyFieldV1::Selection,
                            "ReplaceBlock: pick one replacement block instance",
                            true,
                        );
                        return Ok(self.current_await_input(Some(diagnostic)));
                    };
                    if ids.len() != 1 {
                        return Ok(StepOutcomeV1::Refused {
                            error: make_error(
                                ErrorCodeV1::UnsupportedRoute,
                                corr,
                                FamilyFieldV1::Selection,
                                "ReplaceBlock: pick exactly one replacement block instance",
                                false,
                            ),
                            terminal: false,
                        });
                    }
                    self.resolve_picked_instance(correlation, &selected_ids, include_all, first)
                }
                ParsedInputV1::ChooseDefinitionName(name) => {
                    self.resolve_named_definition(correlation, &selected_ids, include_all, &name)
                }
                _ => {
                    let diagnostic = make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::Input,
                        "ReplaceBlock: pick a replacement instance, List, or Cancel",
                        true,
                    );
                    Ok(self.current_await_input(Some(diagnostic)))
                }
            }
        }

        fn handle_choose_name(
            &mut self,
            correlation: CorrelationV1,
            selected_ids: Vec<ObjectIdV1>,
            include_all: bool,
            parsed: ParsedInputV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let corr = Some(correlation);
            match parsed {
                ParsedInputV1::Enter => {
                    self.phase = Phase::Closed;
                    Ok(StepOutcomeV1::Cancelled)
                }
                ParsedInputV1::Text(raw) => {
                    let trimmed = strip(&raw);
                    if trimmed.is_empty() {
                        self.phase = Phase::Closed;
                        return Ok(StepOutcomeV1::Cancelled);
                    }
                    self.resolve_named_definition(correlation, &selected_ids, include_all, trimmed)
                }
                ParsedInputV1::ChooseDefinitionName(name) => {
                    self.resolve_named_definition(correlation, &selected_ids, include_all, &name)
                }
                _ => {
                    let diagnostic = make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::Input,
                        "ReplaceBlock: enter a block definition name or Cancel",
                        true,
                    );
                    Ok(self.current_await_input(Some(diagnostic)))
                }
            }
        }

        fn resolve_picked_instance(
            &mut self,
            correlation: CorrelationV1,
            selected_ids: &[ObjectIdV1],
            include_all: bool,
            picked_id: ObjectIdV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let corr = Some(correlation);
            if is_nil_id(picked_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Selection,
                    "ReplaceBlock: picked object ID must be non-nil",
                    false,
                ));
            }
            let Some(&idx) = self.snapshot.instance_index.get(&picked_id) else {
                let error = if self.snapshot.non_instances.contains(&picked_id) {
                    make_error(
                        ErrorCodeV1::NotABlockInstance,
                        corr,
                        FamilyFieldV1::TargetDefinition,
                        "ReplaceBlock: picked object is not a block instance",
                        false,
                    )
                } else {
                    make_error(
                        ErrorCodeV1::UnknownObject,
                        corr,
                        FamilyFieldV1::TargetDefinition,
                        "ReplaceBlock: picked object was not found",
                        false,
                    )
                };
                return Ok(StepOutcomeV1::Refused {
                    error,
                    terminal: false,
                });
            };
            let Some(inst) = self.snapshot.instances_in_order.get(idx) else {
                return Err(make_error(
                    ErrorCodeV1::UnknownObject,
                    corr,
                    FamilyFieldV1::TargetDefinition,
                    "ReplaceBlock: picked instance index out of bounds",
                    false,
                ));
            };
            let replacement_def_id = inst.definition_id;
            self.finalize_replacement(correlation, selected_ids, include_all, replacement_def_id)
        }

        fn resolve_named_definition(
            &mut self,
            correlation: CorrelationV1,
            selected_ids: &[ObjectIdV1],
            include_all: bool,
            name: &str,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let corr = Some(correlation);
            let trimmed = strip(name);
            if trimmed.is_empty() {
                return Ok(StepOutcomeV1::Refused {
                    error: make_error(
                        ErrorCodeV1::UnknownDefinitionName,
                        corr,
                        FamilyFieldV1::TargetDefinition,
                        "ReplaceBlock: block definition name must not be empty",
                        false,
                    ),
                    terminal: false,
                });
            }
            let exact_match = self
                .snapshot
                .definitions
                .iter()
                .find(|(_, def_name)| def_name.as_str() == trimmed)
                .map(|(&id, _)| id);
            let replacement_def_id = exact_match.or_else(|| {
                let lowered = trimmed.to_lowercase();
                self.snapshot.names_to_ids.get(&lowered).copied()
            });
            let Some(def_id) = replacement_def_id else {
                let preview = bounded_name_preview(trimmed);
                return Ok(StepOutcomeV1::Refused {
                    error: make_error(
                        ErrorCodeV1::UnknownDefinitionName,
                        corr,
                        FamilyFieldV1::TargetDefinition,
                        format!("ReplaceBlock: block definition '{preview}' was not found"),
                        false,
                    ),
                    terminal: false,
                });
            };
            self.finalize_replacement(correlation, selected_ids, include_all, def_id)
        }

        fn finalize_replacement(
            &mut self,
            correlation: CorrelationV1,
            selected_ids: &[ObjectIdV1],
            include_all: bool,
            replacement_def_id: BlockDefinitionIdV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let corr = Some(correlation);
            let target_ids = self.effective_target_ids(selected_ids, include_all);
            let target_set: BTreeSet<ObjectIdV1> = target_ids.iter().copied().collect();

            let mut expected_operands = Vec::new();
            let mut patches = Vec::new();
            for inst in &self.snapshot.instances_in_order {
                if !target_set.contains(&inst.operand.object_id) {
                    continue;
                }
                if inst.definition_id == replacement_def_id {
                    continue;
                }
                expected_operands.push(inst.operand);
                patches.push(BlockInstancePatchV1 {
                    instance_id: inst.operand.object_id,
                    expected_old_definition_id: inst.definition_id,
                    new_definition_id: replacement_def_id,
                    preserved_transform: inst.transform,
                    mode: inst.mode,
                });
            }

            if patches.is_empty() {
                self.phase = Phase::Closed;
                return Ok(StepOutcomeV1::NoChange {
                    reason: FamilyNoChangeV1::AlreadyTargetDefinition,
                });
            }

            if would_create_cycle(
                &self.snapshot.instances_in_order,
                &target_set,
                replacement_def_id,
            ) {
                self.phase = Phase::Closed;
                return Ok(StepOutcomeV1::Refused {
                    error: make_error(
                        ErrorCodeV1::NestingCycle,
                        corr,
                        FamilyFieldV1::TargetDefinition,
                        "ReplaceBlock: replacement would create a block nesting cycle",
                        false,
                    ),
                    terminal: true,
                });
            }

            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                expected_operands,
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::ReplaceBlock {
                    target_definition_id: replacement_def_id,
                    include_all,
                    patches,
                },
            };
            plan.validate()?;
            self.phase = Phase::Closed;
            Ok(StepOutcomeV1::Ready { plan })
        }

        fn advance_after_selection(&mut self, selected_ids: Vec<ObjectIdV1>) -> StepOutcomeV1 {
            let sibling_count = self.count_other_instances(&selected_ids);
            if sibling_count > 0 {
                self.phase = Phase::AskAll {
                    selected_ids,
                    sibling_count,
                };
            } else {
                self.phase = Phase::PickReplacement {
                    selected_ids,
                    include_all: false,
                    has_other_instances: false,
                };
            }
            self.current_await_input(None)
        }

        fn count_other_instances(&self, selected_ids: &[ObjectIdV1]) -> usize {
            let selected_set: BTreeSet<ObjectIdV1> = selected_ids.iter().copied().collect();
            let mut selected_defs = BTreeSet::new();
            for id in &selected_set {
                if let Some(&idx) = self.snapshot.instance_index.get(id) {
                    if let Some(inst) = self.snapshot.instances_in_order.get(idx) {
                        selected_defs.insert(inst.definition_id);
                    }
                }
            }
            self.snapshot
                .instances_in_order
                .iter()
                .filter(|inst| {
                    !selected_set.contains(&inst.operand.object_id)
                        && selected_defs.contains(&inst.definition_id)
                })
                .count()
        }

        fn effective_target_ids(
            &self,
            selected_ids: &[ObjectIdV1],
            include_all: bool,
        ) -> Vec<ObjectIdV1> {
            let selected_set: BTreeSet<ObjectIdV1> = selected_ids.iter().copied().collect();
            if !include_all {
                return self
                    .snapshot
                    .instances_in_order
                    .iter()
                    .map(|inst| inst.operand.object_id)
                    .filter(|id| selected_set.contains(id))
                    .collect();
            }
            let mut selected_defs = BTreeSet::new();
            for id in &selected_set {
                if let Some(&idx) = self.snapshot.instance_index.get(id) {
                    if let Some(inst) = self.snapshot.instances_in_order.get(idx) {
                        selected_defs.insert(inst.definition_id);
                    }
                }
            }
            self.snapshot
                .instances_in_order
                .iter()
                .filter(|inst| selected_defs.contains(&inst.definition_id))
                .map(|inst| inst.operand.object_id)
                .collect()
        }

        fn sorted_definition_names(&self) -> Vec<String> {
            let mut names: Vec<String> = self.snapshot.definitions.values().cloned().collect();
            names.sort();
            names
        }

        fn validate_instance_ids(
            &self,
            candidate_ids: &[ObjectIdV1],
            corr: Option<CorrelationV1>,
        ) -> Result<Vec<ObjectIdV1>, ErrorV1> {
            let mut seen = BTreeSet::new();
            let mut ordered = Vec::with_capacity(candidate_ids.len());
            for &id in candidate_ids {
                if is_nil_id(id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Selection,
                        "ReplaceBlock: object ID must be non-nil",
                        false,
                    ));
                }
                if !self.snapshot.instance_index.contains_key(&id) {
                    if self.snapshot.non_instances.contains(&id) {
                        return Err(make_error(
                            ErrorCodeV1::NotABlockInstance,
                            corr,
                            FamilyFieldV1::Selection,
                            "ReplaceBlock: selected object is not a block instance",
                            false,
                        ));
                    }
                    return Err(make_error(
                        ErrorCodeV1::UnknownObject,
                        corr,
                        FamilyFieldV1::Selection,
                        "ReplaceBlock: selected object was not found",
                        false,
                    ));
                }
                if seen.insert(id) {
                    ordered.push(id);
                }
            }
            Ok(ordered)
        }

        fn check_operand_revisions(
            &self,
            operands: &[OperandRefV1],
            corr: Option<CorrelationV1>,
        ) -> Result<(), ErrorV1> {
            let mut batch_revs = BTreeMap::new();
            for op in operands {
                if let Some(&prev) = batch_revs.get(&op.object_id) {
                    if prev != op.revision {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::Operands,
                            "conflicting revisions for the same object ID in selection",
                            false,
                        ));
                    }
                } else if let Some(&known) = self.snapshot.operand_revisions.get(&op.object_id) {
                    if known != op.revision {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::Operands,
                            "selection operand revision disagrees with snapshot revision",
                            false,
                        ));
                    }
                }
                batch_revs.insert(op.object_id, op.revision);
            }
            Ok(())
        }

        fn current_await_input(&self, diagnostic: Option<ErrorV1>) -> StepOutcomeV1 {
            let (prompt, actions) = match &self.phase {
                Phase::SelectInstances { staged_ids } => {
                    let actions = if staged_ids.is_empty() {
                        vec![ActionV1::Cancel]
                    } else {
                        vec![ActionV1::ConfirmSelection, ActionV1::Cancel]
                    };
                    (
                        FamilyPromptV1::SelectInstances {
                            staged_ids: staged_ids.clone(),
                        },
                        actions,
                    )
                }
                Phase::AskAll {
                    selected_ids,
                    sibling_count,
                } => (
                    FamilyPromptV1::AskAll {
                        selected_ids: selected_ids.clone(),
                        sibling_count: *sibling_count,
                    },
                    vec![ActionV1::AllYes, ActionV1::AllNo, ActionV1::Cancel],
                ),
                Phase::PickReplacement {
                    selected_ids,
                    include_all,
                    has_other_instances,
                } => {
                    let mut actions = vec![ActionV1::List];
                    if *has_other_instances {
                        actions.push(ActionV1::AllYes);
                        actions.push(ActionV1::AllNo);
                    }
                    actions.push(ActionV1::Cancel);
                    (
                        FamilyPromptV1::PickReplacement {
                            target_ids: self.effective_target_ids(selected_ids, *include_all),
                            include_all: *include_all,
                            has_other_instances: *has_other_instances,
                        },
                        actions,
                    )
                }
                Phase::ChooseDefinitionName {
                    selected_ids,
                    include_all,
                } => (
                    FamilyPromptV1::ChooseDefinitionName {
                        target_ids: self.effective_target_ids(selected_ids, *include_all),
                        include_all: *include_all,
                        available_names: self.sorted_definition_names(),
                    },
                    vec![ActionV1::Cancel],
                ),
                Phase::Closed => {
                    return StepOutcomeV1::Cancelled;
                }
            };
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic,
                actions,
            }
        }
    }

    /// Returns `true` when replacing `target_instance_ids` with `replacement_def_id`
    /// would create a direct or transitive cycle in the block definition nesting graph.
    pub fn would_create_cycle(
        instances: &[BlockInstanceFactV1],
        target_instance_ids: &BTreeSet<ObjectIdV1>,
        replacement_def_id: BlockDefinitionIdV1,
    ) -> bool {
        let mut adjacency: BTreeMap<BlockDefinitionIdV1, BTreeSet<BlockDefinitionIdV1>> =
            BTreeMap::new();
        let mut affected_owners: BTreeSet<BlockDefinitionIdV1> = BTreeSet::new();

        for inst in instances {
            let Some(owner_def) = inst.owner_definition_id else {
                continue;
            };
            let child_def = if target_instance_ids.contains(&inst.operand.object_id) {
                if inst.definition_id != replacement_def_id {
                    affected_owners.insert(owner_def);
                }
                replacement_def_id
            } else {
                inst.definition_id
            };
            adjacency.entry(owner_def).or_default().insert(child_def);
        }

        if affected_owners.is_empty() {
            return false;
        }

        if affected_owners.contains(&replacement_def_id) {
            return true;
        }

        let mut visited: BTreeSet<BlockDefinitionIdV1> = BTreeSet::new();
        let mut queue: VecDeque<BlockDefinitionIdV1> = VecDeque::new();
        visited.insert(replacement_def_id);
        queue.push_back(replacement_def_id);

        while let Some(current) = queue.pop_front() {
            if let Some(children) = adjacency.get(&current) {
                for &next in children {
                    if affected_owners.contains(&next) {
                        return true;
                    }
                    if visited.insert(next) {
                        queue.push_back(next);
                    }
                }
            }
        }

        false
    }

    /// Returns `true` when two 4x4 transforms are identical bit-for-bit (`f64::to_bits`).
    pub fn transforms_bit_equal(left: &TransformMatrixV1, right: &TransformMatrixV1) -> bool {
        left.iter()
            .zip(right.iter())
            .all(|(a, b)| a.to_bits() == b.to_bits())
    }

    fn bounded_name_preview(name: &str) -> String {
        const MAX_PREVIEW_BYTES: usize = 128;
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
            schema_version: SCHEMA_VERSION,
            code,
            correlation,
            field,
            diagnostic: diagnostic.into(),
            retryable,
        }
    }

    fn validate_correlation(correlation: &CorrelationV1) -> Result<(), ErrorV1> {
        if correlation.session_id == 0
            || correlation.request_id == 0
            || is_nil_id(correlation.document_id)
        {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                Some(*correlation),
                FamilyFieldV1::Correlation,
                "correlation requires non-zero session_id, request_id, and non-nil document_id",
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
            if let Some(component) = op.component {
                if is_nil_id(component.owner_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Operands,
                        "component owner_id must be non-nil",
                        false,
                    ));
                }
                if component.owner_id != op.object_id {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Operands,
                        "component owner_id must match operand object_id",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_selection_operands(
        operands: &[OperandRefV1],
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        validate_operands(operands, corr)?;
        for op in operands {
            if op.component.is_some() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Selection,
                    "ReplaceBlock: sub-object component selections cannot be used as whole block instances",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn count_instance_records(
        instances: &[BlockInstanceFactV1],
        corr: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let mut records = 0usize;
        for inst in instances {
            records = records.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Instances,
                    "instance record count overflow",
                    false,
                )
            })?;
            if inst.operand.component.is_some() {
                records = records.checked_add(1).ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Instances,
                        "instance record count overflow",
                        false,
                    )
                })?;
            }
        }
        Ok(records)
    }

    fn count_operand_records(
        operands: &[OperandRefV1],
        corr: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let mut records = 0usize;
        for op in operands {
            records = records.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Operands,
                    "operand record count overflow",
                    false,
                )
            })?;
            if op.component.is_some() {
                records = records.checked_add(1).ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Operands,
                        "operand record count overflow",
                        false,
                    )
                })?;
            }
        }
        Ok(records)
    }

    fn checked_sum(
        parts: &[usize],
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<usize, ErrorV1> {
        let mut total = 0usize;
        for &part in parts {
            total = total.checked_add(part).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    field,
                    "record count overflow",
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
        if text.len() > MAX_TEXT_BYTES {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!(
                    "text length {} exceeds V1 limit {MAX_TEXT_BYTES}",
                    text.len()
                ),
                false,
            ));
        }
        *payload_bytes = payload_bytes.checked_add(text.len()).ok_or_else(|| {
            make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                "payload byte count overflow",
                false,
            )
        })?;
        if *payload_bytes > MAX_PAYLOAD_BYTES {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!(
                    "aggregate payload {} exceeds V1 limit {MAX_PAYLOAD_BYTES}",
                    *payload_bytes
                ),
                false,
            ));
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let corr = Some(event.correlation);
        let mut payload_bytes = 0usize;
        match &event.value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Point(pt) => {
                    if !pt.iter().all(|v| v.is_finite()) {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::Input,
                            "point coordinate is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Scalar(val) => {
                    if !val.is_finite() {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::Input,
                            "scalar value is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Text(text) | ParsedInputV1::ChooseDefinitionName(text) => {
                    validate_text_field(text, &mut payload_bytes, corr, FamilyFieldV1::Input)?;
                }
                ParsedInputV1::Select(operands) => {
                    let count = count_operand_records(operands, corr)?;
                    if count > MAX_RECORDS {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Selection,
                            "selection exceeds V1 record limit",
                            false,
                        ));
                    }
                    validate_selection_operands(operands, corr)?;
                }
                ParsedInputV1::SelectIds(ids) => {
                    if ids.len() > MAX_RECORDS {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Selection,
                            "selection exceeds V1 record limit",
                            false,
                        ));
                    }
                    if ids.iter().any(|&id| is_nil_id(id)) {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Selection,
                            "ReplaceBlock: selection IDs must be non-nil",
                            false,
                        ));
                    }
                }
                ParsedInputV1::PickReplacementInstance(id) => {
                    if is_nil_id(*id) {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Selection,
                            "ReplaceBlock: picked object ID must be non-nil",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::ConfirmSelection
                | ParsedInputV1::All(_)
                | ParsedInputV1::List => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedVersion,
                        corr,
                        FamilyFieldV1::SchemaVersion,
                        "unsupported service reply schema version",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }
}
