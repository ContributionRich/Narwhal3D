//! Offline V1 command-state and request-planning foundation for `SetUserText`
//! (`AttachTo=Attributes`) and `GetUserText` (#725).
//!
//! # Public Source Authority
//!
//! - `narwhal3d/commands.py` (`SetUserTextCmd`, `GetUserTextCmd`) — MEASURED
//!   command names, prompts, `AttachTo` default, two-quote removal sentinel
//!   `""`, `GetUserText` bare-Enter `All keys` behavior, and period-prefixed
//!   key visibility to commands.
//! - `native/command_core/src/protocol.rs` (`Descriptor`, `Descriptor::validate`)
//!   — reused to declare and validate command step/option descriptors.
//! - `native/pure_core/src/user_text_policy.rs` (`classify_key`) — reused for
//!   deterministic key classification (empty, NUL-byte, whitespace-only, and
//!   ordinary/period-prefixed keys).
//!
//! # Honest Activation Boundary
//!
//! This module is a pure-Rust, offline V1 session and immutable plan library
//! local to `command_core`. It does not register a production `CommandId`, set
//! `Executor::Native`, add a C ABI export, mutate `ObjectAttributes` or
//! `GeometryBase`, or retire the Python implementations. `AttachTo=Object` is
//! explicitly preserved as an excluded route (`ObjectAttachRouteExcluded`) with
//! zero attribute patches and zero geometry-user-string mutations.
//!
//! # OURS Compatibility Choices
//!
//! - The V1 versioned envelopes, correlation/request sequence rules, service
//!   request/reply correlation, and resource bounds (`65,536` records/outputs,
//!   `16,384` text bytes, `33,554,432` payload bytes) are OURS project policy.
//! - Requiring explicit stable `ObjectIdV1` selection (rather than display-name
//!   lookup) and rejecting empty `Value("")` so only `""` (`REMOVE_SENTINEL`)
//!   removes a key are OURS safety choices.

/// Version 1 offline Rust contract for `SetAttributeUserText` and
/// `GetAttributeUserText`.
pub mod v1 {
    use crate::protocol::{strip, Descriptor, OptionKind, OptionSpec, StepKind, Value};
    use narwhal_pure_core::user_text_policy::{
        classify_key, KEY_EMPTY, KEY_NUL_BYTE, KEY_WHITESPACE_ONLY,
    };
    use std::collections::BTreeMap;

    /// Supported V1 schema version for all inputs, events, service messages,
    /// steps, plans, and errors.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum total
    /// records across nested operand, component, object-fact, entry, action,
    /// and plan lists.
    pub const MAX_TOTAL_RECORDS_V1: usize = 65_536;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum planned
    /// output instances emitted by a single [`PlanV1`].
    pub const MAX_PLANNED_OUTPUTS_V1: usize = 65_536;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum UTF-8 byte
    /// length for any single text field.
    pub const MAX_TEXT_FIELD_BYTES_V1: usize = 16_384;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum aggregate
    /// UTF-8 text/blob/token payload bytes across a single envelope.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES_V1: usize = 33_554_432;

    /// MEASURED (`narwhal3d/commands.py` `SetUserTextCmd`): documented two-quote
    /// sentinel value (`""`) that removes an existing key.
    pub const REMOVE_SENTINEL: &str = "\"\"";

    /// MEASURED (`narwhal3d/commands.py`): object selection prompt.
    pub const PROMPT_SELECT_OBJECT: &str = "Select an object:";

    /// MEASURED (`narwhal3d/commands.py`): `SetUserText` key prompt with
    /// `AttachTo=Attributes`.
    pub const PROMPT_SET_KEY_ATTRIBUTES: &str = "Text key ( AttachTo=Attributes ):";

    /// MEASURED (`narwhal3d/commands.py`): `SetUserText` key prompt with
    /// `AttachTo=Object`.
    pub const PROMPT_SET_KEY_OBJECT: &str = "Text key ( AttachTo=Object ):";

    /// MEASURED (`narwhal3d/commands.py`): `SetUserText` value prompt with
    /// `AttachTo=Attributes`.
    pub const PROMPT_SET_VALUE_ATTRIBUTES: &str = "Text ( AttachTo=Attributes ):";

    /// MEASURED (`narwhal3d/commands.py`): `SetUserText` value prompt with
    /// `AttachTo=Object`.
    pub const PROMPT_SET_VALUE_OBJECT: &str = "Text ( AttachTo=Object ):";

    /// MEASURED (`narwhal3d/commands.py`): `GetUserText` key prompt.
    pub const PROMPT_GET_KEY: &str = "Text key <All keys>:";

    /// MEASURED (`narwhal3d/commands.py` / `narwhal3d/native_metadata.py`):
    /// named refusal diagnostic when `AttachTo=Object` is selected.
    pub const MSG_OBJECT_ATTACH_EXCLUDED: &str =
        "SetUserText: AttachTo=Object is not implemented yet (geometry metadata SDK probes unqualified)";

    /// MEASURED (`narwhal3d/commands.py`): empty key refusal message.
    pub const MSG_EMPTY_SET_KEY: &str = "SetUserText: a key is required";

    /// MEASURED (`narwhal3d/native_metadata.py`): whitespace-only key refusal message.
    pub const MSG_WHITESPACE_SET_KEY: &str = "SetUserText: a non-whitespace key is required";

    /// MEASURED (`narwhal3d/native_metadata.py`): embedded NUL key refusal message.
    pub const MSG_NUL_SET_KEY: &str = "SetUserText: key cannot contain a NUL byte";

    /// MEASURED (`narwhal3d/commands.py`): empty selection Enter message.
    pub const MSG_NOTHING_SELECTED: &str = "Nothing selected";

    /// Three-dimensional point or axis vector in model coordinates.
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

    /// Geometry kind for an [`ExactRefV1`] service reference.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum GeometryKindV1 {
        Surface,
        Polysurface,
        Solid,
        Curve,
    }

    /// Authority backing an [`ExactRefV1`] service reference.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExactAuthorityV1 {
        OcctMasterWithRecipe,
        ExactNurbsWithRecipe,
        ExactPlanarWithRecipe,
    }

    /// Owned, bounded exact-service reference plus typed facts.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
    }

    /// Already-resolved curve frame facts (unused by attribute user text).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CurveFrameFactsV1 {
        pub curve: OperandRefV1,
        pub point: Point3,
        pub tangent: Point3,
    }

    /// Operation admitted by this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum AttributeUserTextOperationV1 {
        SetAttributeUserText,
        GetAttributeUserText,
    }

    impl AttributeUserTextOperationV1 {
        /// Canonical command name, MEASURED from `narwhal3d/commands.py`.
        pub const fn command_name(self) -> &'static str {
            match self {
                Self::SetAttributeUserText => "SetUserText",
                Self::GetAttributeUserText => "GetUserText",
            }
        }

        /// Builds and reuses the `protocol::Descriptor` for this command.
        pub fn descriptor(self) -> Descriptor {
            match self {
                Self::SetAttributeUserText => Descriptor {
                    name: self.command_name().to_owned(),
                    steps: vec![
                        (PROMPT_SELECT_OBJECT.to_owned(), StepKind::Objects),
                        ("Text key:".to_owned(), StepKind::Text),
                        ("Text:".to_owned(), StepKind::Text),
                    ],
                    variable_points: false,
                    options: vec![OptionSpec {
                        name: "AttachTo".to_owned(),
                        kind: OptionKind::Enum(vec!["Attributes".to_owned(), "Object".to_owned()]),
                        default: Some(Value::Text("Attributes".to_owned())),
                    }],
                    preselect_names: 1,
                    cancel_on_empty_set: false,
                    silent_empty_cancel: false,
                    mode_switches: Vec::new(),
                    step_options: Vec::new(),
                },
                Self::GetAttributeUserText => Descriptor {
                    name: self.command_name().to_owned(),
                    steps: vec![
                        (PROMPT_SELECT_OBJECT.to_owned(), StepKind::Objects),
                        (PROMPT_GET_KEY.to_owned(), StepKind::Text),
                    ],
                    variable_points: false,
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

    /// Attachment target option for `SetUserText`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum AttachToV1 {
        Attributes,
        Object,
    }

    /// Options snapshot supplied at `Session::begin`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct AttributeOptionsV1 {
        pub attach_to: AttachToV1,
    }

    impl Default for AttributeOptionsV1 {
        fn default() -> Self {
            Self {
                attach_to: AttachToV1::Attributes,
            }
        }
    }

    /// Single key/value attribute user-text entry.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct AttributeTextEntryV1 {
        pub key: String,
        pub value: String,
    }

    /// Authoritative object attribute facts in the input snapshot.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ObjectAttributeFactsV1 {
        pub operand: OperandRefV1,
        pub entries: Vec<AttributeTextEntryV1>,
    }

    /// Family-specific initial snapshot for `SetAttributeUserText` and
    /// `GetAttributeUserText`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyInputV1 {
        pub operation: AttributeUserTextOperationV1,
        pub objects: Vec<ObjectAttributeFactsV1>,
        pub options: AttributeOptionsV1,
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

    /// Parsed user input variants accepted by [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        ObjectSelection(Vec<OperandRefV1>),
        Key(String),
        Value(String),
        AttachTo(AttachToV1),
        EnterQueryAll,
    }

    /// Service kind discriminator for [`ServiceCorrelationV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        QueryAttributeText,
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

    /// Read-only attribute-text query emitted before finalizing a plan or no-change.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        QueryAttributeText {
            object_id: ObjectIdV1,
            key: Option<String>,
        },
    }

    /// Versioned service request emitted via [`StepOutcomeV1::AwaitService`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Typed service reply payload for attribute user-text queries.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceResultV1 {
        AttributeTextRows {
            object_id: ObjectIdV1,
            entries: Vec<AttributeTextEntryV1>,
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

    impl ServiceReplyV1 {
        /// Validates V1 schema version, service correlation identity, bounds,
        /// and nested refusal error version/bounds.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported ServiceReplyV1 schema_version {} (expected {})",
                        self.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            if self.correlation.session_id == 0
                || self.correlation.document_id == NIL_ID
                || self.correlation.service_request_id == 0
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::ServiceReply,
                    "service reply requires nonzero session_id, nonzero service_request_id, and non-nil document_id",
                    false,
                ));
            }
            let mut records = 0usize;
            let mut payload_bytes = 0usize;
            validate_service_result(&self.result, &mut records, &mut payload_bytes, None)
        }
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

    /// Prompt emitted while awaiting user input.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectObject {
            operation: AttributeUserTextOperationV1,
            prompt: String,
            attach_to: AttachToV1,
        },
        SetKey {
            object_id: ObjectIdV1,
            prompt: String,
            attach_to: AttachToV1,
        },
        SetValue {
            object_id: ObjectIdV1,
            key: String,
            prompt: String,
            attach_to: AttachToV1,
        },
        GetKey {
            object_id: ObjectIdV1,
            prompt: String,
        },
    }

    /// Declared source-compatible session actions offered at prompts.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        AttachToAttributes,
        AttachToObject,
        EnterQueryAll,
        Cancel,
    }

    /// Explicit no-change completion reason (no plan emitted, no Undo record).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        AttributeUnchanged {
            object_id: ObjectIdV1,
            key: String,
            message: String,
        },
    }

    /// Document history-record intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Planned attribute user-text operation on `ObjectAttributes`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum AttributeTextActionV1 {
        Set { key: String, value: String },
        Remove { key: String },
        QueryOne { key: String },
        QueryAll,
    }

    /// Family-specific immutable plan payload. Never carries geometry-user-string patches.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPlanV1 {
        AttributeText {
            object_id: ObjectIdV1,
            action: AttributeTextActionV1,
            expected_old: Option<String>,
            entries: Vec<AttributeTextEntryV1>,
        },
    }

    /// Immutable, versioned owner-intent plan emitted on [`StepOutcomeV1::Ready`].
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
        /// Validates all V1 structural, version, identity, bounds, history-intent,
        /// non-deletion, and attribute-text invariants.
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
                    FamilyFieldV1::ConsumeIds,
                    "attribute user-text plans must have empty consume_ids",
                    false,
                ));
            }

            let mut records = 0usize;
            let mut payload_bytes = 0usize;
            validate_operands(&self.expected_operands, &mut records, corr)?;

            let FamilyPlanV1::AttributeText {
                object_id,
                action,
                expected_old,
                entries,
            } = &self.family;

            if *object_id == NIL_ID {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Plan,
                    "plan object_id must be non-nil",
                    false,
                ));
            }

            if self.expected_operands.len() != 1
                || self
                    .expected_operands
                    .first()
                    .is_none_or(|op| op.object_id != *object_id || op.component.is_some())
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "expected_operands must contain exactly the single whole target object",
                    false,
                ));
            }

            add_record_count(&mut records, 1, corr, FamilyFieldV1::Plan)?;
            validate_entries(
                entries,
                &mut records,
                &mut payload_bytes,
                corr,
                FamilyFieldV1::Plan,
            )?;

            if let Some(old) = expected_old {
                validate_text_field(old, &mut payload_bytes, corr, FamilyFieldV1::Plan)?;
            }

            let planned_outputs: usize = match action {
                AttributeTextActionV1::Set { key, value } => {
                    if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "Set plan requires ExistingSingleRecordOnApply history intent",
                            false,
                        ));
                    }
                    validate_set_key_for_plan(key, corr)?;
                    validate_text_field(key, &mut payload_bytes, corr, FamilyFieldV1::Key)?;
                    validate_text_field(value, &mut payload_bytes, corr, FamilyFieldV1::Value)?;
                    if value.is_empty() || value == REMOVE_SENTINEL {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Value,
                            "Set plan requires a non-empty non-removal value",
                            false,
                        ));
                    }
                    if expected_old.as_deref() == Some(value.as_str()) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "Set plan cannot emit a no-op same-value patch",
                            false,
                        ));
                    }
                    if !entries.is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "Set plan must not carry query result entries",
                            false,
                        ));
                    }
                    1
                }
                AttributeTextActionV1::Remove { key } => {
                    if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "Remove plan requires ExistingSingleRecordOnApply history intent",
                            false,
                        ));
                    }
                    validate_set_key_for_plan(key, corr)?;
                    validate_text_field(key, &mut payload_bytes, corr, FamilyFieldV1::Key)?;
                    if expected_old.as_deref().is_none_or(str::is_empty) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "Remove plan requires an existing non-empty attribute value",
                            false,
                        ));
                    }
                    if !entries.is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "Remove plan must not carry query result entries",
                            false,
                        ));
                    }
                    1
                }
                AttributeTextActionV1::QueryOne { key } => {
                    if self.history_intent != HistoryIntentV1::NoNewRecord {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "QueryOne plan requires HistoryIntentV1::NoNewRecord",
                            false,
                        ));
                    }
                    validate_query_key_for_plan(key, corr)?;
                    validate_text_field(key, &mut payload_bytes, corr, FamilyFieldV1::Key)?;
                    if entries.len() > 1 || entries.iter().any(|entry| entry.key != *key) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "QueryOne plan entries must match the queried key",
                            false,
                        ));
                    }
                    0
                }
                AttributeTextActionV1::QueryAll => {
                    if self.history_intent != HistoryIntentV1::NoNewRecord {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "QueryAll plan requires HistoryIntentV1::NoNewRecord",
                            false,
                        ));
                    }
                    if expected_old.is_some() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "QueryAll plan must not set expected_old",
                            false,
                        ));
                    }
                    0
                }
            };

            if planned_outputs > MAX_PLANNED_OUTPUTS_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    format!(
                        "planned output instances {} exceeds MAX_PLANNED_OUTPUTS_V1 ({})",
                        planned_outputs, MAX_PLANNED_OUTPUTS_V1
                    ),
                    false,
                ));
            }

            Ok(())
        }
    }

    /// Typed error codes for V1 envelope, correlation, service, and family rejections.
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
        EmptySetKey,
        MissingObject,
        ObjectAttachRouteExcluded,
    }

    /// Field locator identifying which envelope or family field triggered an error.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Session,
        Correlation,
        Operands,
        Frame,
        Objects,
        Options,
        Key,
        Value,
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

        /// Validates V1 schema version and diagnostic length bound.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported ErrorV1 schema_version {} (expected {})",
                        self.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_FIELD_BYTES_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Session,
                    "error diagnostic exceeds MAX_TEXT_FIELD_BYTES_V1",
                    false,
                ));
            }
            Ok(())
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

    impl StepV1 {
        /// Validates V1 structural invariants across the step and its nested outcome.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported StepV1 schema_version {} (expected {})",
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
                    "step request_id must be at least 1",
                    false,
                ));
            }
            match &self.outcome {
                StepOutcomeV1::AwaitInput {
                    diagnostic,
                    actions,
                    ..
                } => {
                    if actions.len() > MAX_TOTAL_RECORDS_V1 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Session,
                            "step actions exceed MAX_TOTAL_RECORDS_V1",
                            false,
                        ));
                    }
                    if let Some(err) = diagnostic {
                        err.validate()?;
                    }
                    Ok(())
                }
                StepOutcomeV1::AwaitService { request } => {
                    if request.schema_version != SCHEMA_VERSION_V1 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedVersion,
                            corr,
                            FamilyFieldV1::SchemaVersion,
                            "service request schema_version must be 1",
                            false,
                        ));
                    }
                    Ok(())
                }
                StepOutcomeV1::Ready { plan } => plan.validate(),
                StepOutcomeV1::NoChange { .. } | StepOutcomeV1::Cancelled => Ok(()),
                StepOutcomeV1::Refused { error, .. } => error.validate(),
            }
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Phase {
        AwaitObject,
        AwaitKey {
            object: OperandRefV1,
        },
        AwaitValue {
            object: OperandRefV1,
            key: String,
        },
        AwaitSetService {
            object: OperandRefV1,
            key: String,
            value: String,
            pending: ServiceRequestV1,
        },
        AwaitGetService {
            object: OperandRefV1,
            key: Option<String>,
            pending: ServiceRequestV1,
        },
        Closed,
    }

    /// Offline V1 state machine for `SetUserText` (`AttachTo=Attributes`) and
    /// `GetUserText`.
    ///
    /// Each `Session` owns its correlation state, request watermark, service
    /// request counter, and staged choices; independent concurrent sessions
    /// share no mutable state.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        operation: AttributeUserTextOperationV1,
        attach_to: AttachToV1,
        objects: BTreeMap<ObjectIdV1, OperandRefV1>,
        phase: Phase,
    }

    impl Session {
        /// Validates the complete V1 initial snapshot and begins a session.
        ///
        /// Behaviour:
        /// - If `AttachTo=Object` is set upfront on `InputV1`, refuses immediately
        ///   with [`ErrorCodeV1::ObjectAttachRouteExcluded`] (`terminal: true`),
        ///   emitting zero attribute patches and zero service requests.
        /// - Preselection (`preselect_names = 1`) accepts exactly one whole-object
        ///   operand present in `family.objects` at a matching revision and advances
        ///   directly to the key prompt.
        /// - Missing or ambiguous preselections stay at the object-selection prompt
        ///   with a retryable diagnostic rather than silently picking an arbitrary
        ///   object.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let corr = Some(input.correlation);
            if input.schema_version != SCHEMA_VERSION_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported InputV1 schema_version {} (expected {})",
                        input.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }

            // Validate bounds and finiteness before identity/sequence and family logic.
            let mut records = 0usize;
            let mut payload_bytes = 0usize;
            if let Some(frame) = &input.frame {
                validate_frame(frame, corr)?;
            }
            validate_operands(&input.operands, &mut records, corr)?;

            let mut objects = BTreeMap::new();
            for fact in &input.family.objects {
                add_record_count(&mut records, 1, corr, FamilyFieldV1::Objects)?;
                if fact.operand.object_id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Objects,
                        "object fact operand object_id must be non-nil",
                        false,
                    ));
                }
                if let Some(component) = &fact.operand.component {
                    add_record_count(&mut records, 1, corr, FamilyFieldV1::Objects)?;
                    if component.owner_id == NIL_ID {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Objects,
                            "object fact component owner_id must be non-nil",
                            false,
                        ));
                    }
                }
                validate_entries(
                    &fact.entries,
                    &mut records,
                    &mut payload_bytes,
                    corr,
                    FamilyFieldV1::Objects,
                )?;
                if objects
                    .insert(fact.operand.object_id, fact.operand)
                    .is_some()
                {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Objects,
                        "duplicate object_id in family.objects",
                        false,
                    ));
                }
            }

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

            let descriptor = input.family.operation.descriptor();
            if descriptor.validate().is_err() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Session,
                    "internal protocol descriptor validation failed",
                    false,
                ));
            }

            let mut session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                operation: input.family.operation,
                attach_to: input.family.options.attach_to,
                objects,
                phase: Phase::Closed,
            };

            if input.family.options.attach_to == AttachToV1::Object {
                let error = ErrorV1::new(
                    ErrorCodeV1::ObjectAttachRouteExcluded,
                    corr,
                    FamilyFieldV1::Options,
                    MSG_OBJECT_ATTACH_EXCLUDED,
                    false,
                );
                return Ok((
                    session,
                    StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: input.correlation,
                        outcome: StepOutcomeV1::Refused {
                            error,
                            terminal: true,
                        },
                    },
                ));
            }

            let (phase, diagnostic) = match input.operands.as_slice() {
                [] => (Phase::AwaitObject, None),
                [candidate] => match session.resolve_object_candidate(*candidate, corr)? {
                    Ok(object) => (Phase::AwaitKey { object }, None),
                    Err(diag) => (Phase::AwaitObject, Some(diag)),
                },
                _ => (
                    Phase::AwaitObject,
                    Some(ErrorV1::new(
                        ErrorCodeV1::MissingObject,
                        corr,
                        FamilyFieldV1::Operands,
                        format!(
                            "{}: select exactly one object",
                            session.operation.command_name()
                        ),
                        true,
                    )),
                ),
            };

            session.phase = phase;
            let step = session.make_prompt_step(input.correlation, diagnostic);
            Ok((session, step))
        }

        /// Advances a live session with one versioned event.
        ///
        /// A closed session is checked first (`AlreadyComplete`). On any `Err`
        /// rejection (version, bounds, non-finite data, identity, revision,
        /// request sequence, unexpected service, or reply mismatch), neither the
        /// session state nor the accepted-request watermark changes.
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

            // 4. Phase dispatch.
            match self.phase.clone() {
                Phase::Closed => Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    corr,
                    FamilyFieldV1::Session,
                    "session is already complete",
                    false,
                )),
                Phase::AwaitObject => self.feed_await_object(event),
                Phase::AwaitKey { object } => self.feed_await_key(event, object),
                Phase::AwaitValue { object, key } => self.feed_await_value(event, object, key),
                Phase::AwaitSetService {
                    object,
                    key,
                    value,
                    pending,
                } => self.feed_await_set_service(event, object, key, value, pending),
                Phase::AwaitGetService {
                    object,
                    key,
                    pending,
                } => self.feed_await_get_service(event, object, key, pending),
            }
        }

        fn feed_await_object(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let parsed = match event.value {
                EventValueV1::ServiceReply(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnexpectedService,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "unexpected service reply while awaiting object selection",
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
                ParsedInputV1::AttachTo(target) => self.apply_attach_to(event.correlation, target),
                ParsedInputV1::Enter | ParsedInputV1::EnterQueryAll => {
                    // MEASURED (`commands.py:_feed_objects_step`): Enter with nothing
                    // selected stays at the object prompt and never queries an arbitrary object.
                    self.last_request_id = event.correlation.request_id;
                    let diag = ErrorV1::new(
                        ErrorCodeV1::MissingObject,
                        corr,
                        FamilyFieldV1::Operands,
                        MSG_NOTHING_SELECTED,
                        true,
                    );
                    Ok(self.make_prompt_step(event.correlation, Some(diag)))
                }
                ParsedInputV1::ObjectSelection(ops) | ParsedInputV1::Select(ops) => {
                    match ops.as_slice() {
                        [] => {
                            self.last_request_id = event.correlation.request_id;
                            let diag = ErrorV1::new(
                                ErrorCodeV1::MissingObject,
                                corr,
                                FamilyFieldV1::Operands,
                                MSG_NOTHING_SELECTED,
                                true,
                            );
                            Ok(self.make_prompt_step(event.correlation, Some(diag)))
                        }
                        [candidate] => match self.resolve_object_candidate(*candidate, corr)? {
                            Ok(object) => {
                                self.last_request_id = event.correlation.request_id;
                                self.phase = Phase::AwaitKey { object };
                                Ok(self.make_prompt_step(event.correlation, None))
                            }
                            Err(diag) => {
                                self.last_request_id = event.correlation.request_id;
                                Ok(self.make_prompt_step(event.correlation, Some(diag)))
                            }
                        },
                        _ => {
                            self.last_request_id = event.correlation.request_id;
                            let diag = ErrorV1::new(
                                ErrorCodeV1::MissingObject,
                                corr,
                                FamilyFieldV1::Operands,
                                format!(
                                    "{}: select exactly one object",
                                    self.operation.command_name()
                                ),
                                true,
                            );
                            Ok(self.make_prompt_step(event.correlation, Some(diag)))
                        }
                    }
                }
                ParsedInputV1::Text(raw) => {
                    if let Some(target) = self.parse_attach_to_option(&raw) {
                        return self.apply_attach_to(event.correlation, target);
                    }
                    let trimmed = strip(&raw);
                    self.last_request_id = event.correlation.request_id;
                    let diag = if trimmed.is_empty() {
                        ErrorV1::new(
                            ErrorCodeV1::MissingObject,
                            corr,
                            FamilyFieldV1::Operands,
                            MSG_NOTHING_SELECTED,
                            true,
                        )
                    } else {
                        ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Operands,
                            format!(
                                "{}: object selection requires a stable object ID",
                                self.operation.command_name()
                            ),
                            true,
                        )
                    };
                    Ok(self.make_prompt_step(event.correlation, Some(diag)))
                }
                ParsedInputV1::Key(_)
                | ParsedInputV1::Value(_)
                | ParsedInputV1::Point(_)
                | ParsedInputV1::Scalar(_) => {
                    self.last_request_id = event.correlation.request_id;
                    let diag = ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::EventValue,
                        format!("{}: select an object first", self.operation.command_name()),
                        true,
                    );
                    Ok(self.make_prompt_step(event.correlation, Some(diag)))
                }
            }
        }

        fn feed_await_key(
            &mut self,
            event: EventV1,
            object: OperandRefV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let parsed = match event.value {
                EventValueV1::ServiceReply(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnexpectedService,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "unexpected service reply while awaiting key input",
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
                ParsedInputV1::AttachTo(target) => self.apply_attach_to(event.correlation, target),
                ParsedInputV1::Enter => match self.operation {
                    AttributeUserTextOperationV1::SetAttributeUserText => {
                        // MEASURED (`commands.py:_feed`): bare Enter on a fixed TEXT step cancels.
                        self.last_request_id = event.correlation.request_id;
                        self.phase = Phase::Closed;
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: event.correlation,
                            outcome: StepOutcomeV1::Cancelled,
                        })
                    }
                    AttributeUserTextOperationV1::GetAttributeUserText => {
                        // MEASURED (`commands.py:GetUserTextCmd._feed`): bare Enter queries AllKeys.
                        self.issue_get_query(event.correlation, object, None)
                    }
                },
                ParsedInputV1::EnterQueryAll => match self.operation {
                    AttributeUserTextOperationV1::SetAttributeUserText => {
                        self.last_request_id = event.correlation.request_id;
                        let diag = ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Key,
                            "SetUserText: EnterQueryAll applies only to GetUserText",
                            true,
                        );
                        Ok(self.make_prompt_step(event.correlation, Some(diag)))
                    }
                    AttributeUserTextOperationV1::GetAttributeUserText => {
                        self.issue_get_query(event.correlation, object, None)
                    }
                },
                ParsedInputV1::Key(raw_key) => {
                    self.accept_key_input(event.correlation, object, raw_key, false)
                }
                ParsedInputV1::Text(raw) => {
                    if let Some(target) = self.parse_attach_to_option(&raw) {
                        return self.apply_attach_to(event.correlation, target);
                    }
                    let trimmed = strip(&raw);
                    if trimmed.is_empty() {
                        return match self.operation {
                            AttributeUserTextOperationV1::SetAttributeUserText => {
                                self.last_request_id = event.correlation.request_id;
                                self.phase = Phase::Closed;
                                Ok(StepV1 {
                                    schema_version: SCHEMA_VERSION_V1,
                                    correlation: event.correlation,
                                    outcome: StepOutcomeV1::Cancelled,
                                })
                            }
                            AttributeUserTextOperationV1::GetAttributeUserText => {
                                self.issue_get_query(event.correlation, object, None)
                            }
                        };
                    }
                    self.accept_key_input(event.correlation, object, trimmed.to_owned(), true)
                }
                ParsedInputV1::Value(_)
                | ParsedInputV1::Point(_)
                | ParsedInputV1::Scalar(_)
                | ParsedInputV1::Select(_)
                | ParsedInputV1::ObjectSelection(_) => {
                    self.last_request_id = event.correlation.request_id;
                    let diag = ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::Key,
                        format!("{}: a text key is required", self.operation.command_name()),
                        true,
                    );
                    Ok(self.make_prompt_step(event.correlation, Some(diag)))
                }
            }
        }

        fn accept_key_input(
            &mut self,
            correlation: CorrelationV1,
            object: OperandRefV1,
            key: String,
            _from_text: bool,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
            match classify_key(&key) {
                KEY_EMPTY => {
                    self.last_request_id = correlation.request_id;
                    let msg = match self.operation {
                        AttributeUserTextOperationV1::SetAttributeUserText => MSG_EMPTY_SET_KEY,
                        AttributeUserTextOperationV1::GetAttributeUserText => {
                            "GetUserText: provide a key or use EnterQueryAll"
                        }
                    };
                    let diag = ErrorV1::new(
                        ErrorCodeV1::EmptySetKey,
                        corr,
                        FamilyFieldV1::Key,
                        msg,
                        true,
                    );
                    Ok(self.make_prompt_step(correlation, Some(diag)))
                }
                KEY_NUL_BYTE => {
                    self.last_request_id = correlation.request_id;
                    let diag = ErrorV1::new(
                        ErrorCodeV1::EmptySetKey,
                        corr,
                        FamilyFieldV1::Key,
                        MSG_NUL_SET_KEY,
                        true,
                    );
                    Ok(self.make_prompt_step(correlation, Some(diag)))
                }
                KEY_WHITESPACE_ONLY => {
                    self.last_request_id = correlation.request_id;
                    let diag = ErrorV1::new(
                        ErrorCodeV1::EmptySetKey,
                        corr,
                        FamilyFieldV1::Key,
                        MSG_WHITESPACE_SET_KEY,
                        true,
                    );
                    Ok(self.make_prompt_step(correlation, Some(diag)))
                }
                _ => match self.operation {
                    // KEY_ALLOWED (including period-prefixed keys like `.hidden`)
                    // and attribute keys are admitted for AttachTo=Attributes and GetUserText.
                    AttributeUserTextOperationV1::SetAttributeUserText => {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::AwaitValue { object, key };
                        Ok(self.make_prompt_step(correlation, None))
                    }
                    AttributeUserTextOperationV1::GetAttributeUserText => {
                        self.issue_get_query(correlation, object, Some(key))
                    }
                },
            }
        }

        fn feed_await_value(
            &mut self,
            event: EventV1,
            object: OperandRefV1,
            key: String,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let parsed = match event.value {
                EventValueV1::ServiceReply(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnexpectedService,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "unexpected service reply while awaiting attribute value",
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
                ParsedInputV1::AttachTo(target) => self.apply_attach_to(event.correlation, target),
                ParsedInputV1::Enter => {
                    // MEASURED (`commands.py:_feed`): bare Enter on a fixed TEXT step cancels.
                    self.last_request_id = event.correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    })
                }
                ParsedInputV1::Value(value) => {
                    if value.is_empty() {
                        // OURS: reject empty string at SetValue so only `""` removes a key.
                        self.last_request_id = event.correlation.request_id;
                        let diag = ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Value,
                            "SetUserText: value cannot be empty; use \"\" to remove a key",
                            true,
                        );
                        return Ok(self.make_prompt_step(event.correlation, Some(diag)));
                    }
                    self.route_set_execution(event.correlation, object, key, value)
                }
                ParsedInputV1::Text(raw) => {
                    if let Some(target) = self.parse_attach_to_option(&raw) {
                        return self.apply_attach_to(event.correlation, target);
                    }
                    let trimmed = strip(&raw);
                    if trimmed.is_empty() {
                        self.last_request_id = event.correlation.request_id;
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: event.correlation,
                            outcome: StepOutcomeV1::Cancelled,
                        });
                    }
                    self.route_set_execution(event.correlation, object, key, trimmed.to_owned())
                }
                ParsedInputV1::Key(_)
                | ParsedInputV1::EnterQueryAll
                | ParsedInputV1::Point(_)
                | ParsedInputV1::Scalar(_)
                | ParsedInputV1::Select(_)
                | ParsedInputV1::ObjectSelection(_) => {
                    self.last_request_id = event.correlation.request_id;
                    let diag = ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::Value,
                        "SetUserText: a text value (or \"\" to remove) is required",
                        true,
                    );
                    Ok(self.make_prompt_step(event.correlation, Some(diag)))
                }
            }
        }

        fn route_set_execution(
            &mut self,
            correlation: CorrelationV1,
            object: OperandRefV1,
            key: String,
            value: String,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
            match self.attach_to {
                AttachToV1::Attributes => {
                    let request =
                        self.build_query_request(object.object_id, Some(key.clone()), corr)?;
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::AwaitSetService {
                        object,
                        key,
                        value,
                        pending: request.clone(),
                    };
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitService { request },
                    })
                }
                AttachToV1::Object => {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    let error = ErrorV1::new(
                        ErrorCodeV1::ObjectAttachRouteExcluded,
                        corr,
                        FamilyFieldV1::Options,
                        MSG_OBJECT_ATTACH_EXCLUDED,
                        false,
                    );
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

        fn issue_get_query(
            &mut self,
            correlation: CorrelationV1,
            object: OperandRefV1,
            key: Option<String>,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
            let request = self.build_query_request(object.object_id, key.clone(), corr)?;
            self.last_request_id = correlation.request_id;
            self.phase = Phase::AwaitGetService {
                object,
                key,
                pending: request.clone(),
            };
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitService { request },
            })
        }

        fn feed_await_set_service(
            &mut self,
            event: EventV1,
            object: OperandRefV1,
            key: String,
            value: String,
            pending: ServiceRequestV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let reply = match self.extract_service_reply(event.clone(), &pending)? {
                Ok(reply) => reply,
                Err(cancelled_step) => return Ok(cancelled_step),
            };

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
                FamilyServiceResultV1::AttributeTextRows { object_id, entries } => {
                    if object_id != object.object_id {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            corr,
                            FamilyFieldV1::ServiceReply,
                            "service reply object_id does not match pending target object",
                            false,
                        ));
                    }
                    let expected_old = entries
                        .iter()
                        .find(|entry| entry.key == key)
                        .map(|entry| entry.value.clone());
                    let removing = value == REMOVE_SENTINEL;
                    if removing {
                        if expected_old.as_deref().unwrap_or("").is_empty() {
                            self.last_request_id = event.correlation.request_id;
                            self.phase = Phase::Closed;
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation: event.correlation,
                                outcome: StepOutcomeV1::NoChange {
                                    reason: FamilyNoChangeV1::AttributeUnchanged {
                                        object_id,
                                        key: key.clone(),
                                        message: format!("SetUserText: '{key}' is unchanged"),
                                    },
                                },
                            });
                        }
                        let plan = PlanV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: event.correlation,
                            expected_operands: vec![object],
                            consume_ids: Vec::new(),
                            history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                            family: FamilyPlanV1::AttributeText {
                                object_id,
                                action: AttributeTextActionV1::Remove { key },
                                expected_old,
                                entries: Vec::new(),
                            },
                        };
                        plan.validate()?;
                        self.last_request_id = event.correlation.request_id;
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: event.correlation,
                            outcome: StepOutcomeV1::Ready { plan },
                        });
                    }

                    if expected_old.as_deref() == Some(value.as_str()) {
                        self.last_request_id = event.correlation.request_id;
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: event.correlation,
                            outcome: StepOutcomeV1::NoChange {
                                reason: FamilyNoChangeV1::AttributeUnchanged {
                                    object_id,
                                    key: key.clone(),
                                    message: format!("SetUserText: '{key}' is unchanged"),
                                },
                            },
                        });
                    }

                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        expected_operands: vec![object],
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::AttributeText {
                            object_id,
                            action: AttributeTextActionV1::Set { key, value },
                            expected_old,
                            entries: Vec::new(),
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

        fn feed_await_get_service(
            &mut self,
            event: EventV1,
            object: OperandRefV1,
            key: Option<String>,
            pending: ServiceRequestV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let reply = match self.extract_service_reply(event.clone(), &pending)? {
                Ok(reply) => reply,
                Err(cancelled_step) => return Ok(cancelled_step),
            };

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
                FamilyServiceResultV1::AttributeTextRows { object_id, entries } => {
                    if object_id != object.object_id {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            corr,
                            FamilyFieldV1::ServiceReply,
                            "service reply object_id does not match pending target object",
                            false,
                        ));
                    }
                    let (action, expected_old, out_entries) = match key {
                        Some(queried_key) => {
                            let matched =
                                entries.into_iter().find(|entry| entry.key == queried_key);
                            let expected = matched.as_ref().map(|entry| entry.value.clone());
                            let list = matched.into_iter().collect();
                            (
                                AttributeTextActionV1::QueryOne { key: queried_key },
                                expected,
                                list,
                            )
                        }
                        None => {
                            // MEASURED (`commands.py:GetUserTextCmd`): AllKeys preserves
                            // period-prefixed keys rather than hiding them.
                            (AttributeTextActionV1::QueryAll, None, entries)
                        }
                    };
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        expected_operands: vec![object],
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::NoNewRecord,
                        family: FamilyPlanV1::AttributeText {
                            object_id,
                            action,
                            expected_old,
                            entries: out_entries,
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

        fn extract_service_reply(
            &mut self,
            event: EventV1,
            pending: &ServiceRequestV1,
        ) -> Result<Result<ServiceReplyV1, StepV1>, ErrorV1> {
            let corr = Some(event.correlation);
            let reply = match event.value {
                EventValueV1::Parsed(ParsedInputV1::Cancel) => {
                    self.last_request_id = event.correlation.request_id;
                    self.phase = Phase::Closed;
                    return Ok(Err(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    }));
                }
                EventValueV1::Parsed(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::OutOfOrderRequest,
                        corr,
                        FamilyFieldV1::EventValue,
                        "session is awaiting QueryAttributeText service reply",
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
                    "service reply correlation does not match pending QueryAttributeText request",
                    false,
                ));
            }
            Ok(Ok(reply))
        }

        fn build_query_request(
            &mut self,
            object_id: ObjectIdV1,
            key: Option<String>,
            corr: Option<CorrelationV1>,
        ) -> Result<ServiceRequestV1, ErrorV1> {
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
            self.next_service_request_id = next_service_id;
            Ok(ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.document_revision,
                    kind: FamilyServiceKindV1::QueryAttributeText,
                },
                request: FamilyServiceRequestV1::QueryAttributeText { object_id, key },
            })
        }

        fn resolve_object_candidate(
            &self,
            candidate: OperandRefV1,
            corr: Option<CorrelationV1>,
        ) -> Result<Result<OperandRefV1, ErrorV1>, ErrorV1> {
            if candidate.component.is_some() {
                return Ok(Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Operands,
                    format!(
                        "{}: attribute user text requires a whole object, not a sub-object component",
                        self.operation.command_name()
                    ),
                    true,
                )));
            }
            let Some(&known) = self.objects.get(&candidate.object_id) else {
                return Ok(Err(ErrorV1::new(
                    ErrorCodeV1::MissingObject,
                    corr,
                    FamilyFieldV1::Operands,
                    format!(
                        "{}: no object matches the selected ID",
                        self.operation.command_name()
                    ),
                    true,
                )));
            };
            if candidate.revision != known.revision {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    corr,
                    FamilyFieldV1::Operands,
                    format!(
                        "selected object revision {} does not match snapshot revision {}",
                        candidate.revision, known.revision
                    ),
                    false,
                ));
            }
            Ok(Ok(known))
        }

        fn apply_attach_to(
            &mut self,
            correlation: CorrelationV1,
            target: AttachToV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
            self.last_request_id = correlation.request_id;
            match self.operation {
                AttributeUserTextOperationV1::GetAttributeUserText => {
                    let diag = ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::Options,
                        "GetUserText: AttachTo option is not supported",
                        true,
                    );
                    Ok(self.make_prompt_step(correlation, Some(diag)))
                }
                AttributeUserTextOperationV1::SetAttributeUserText => {
                    self.attach_to = target;
                    let diag = match target {
                        AttachToV1::Attributes => None,
                        AttachToV1::Object => Some(ErrorV1::new(
                            ErrorCodeV1::ObjectAttachRouteExcluded,
                            corr,
                            FamilyFieldV1::Options,
                            MSG_OBJECT_ATTACH_EXCLUDED,
                            true,
                        )),
                    };
                    Ok(self.make_prompt_step(correlation, diag))
                }
            }
        }

        fn parse_attach_to_option(&self, raw: &str) -> Option<AttachToV1> {
            if self.operation != AttributeUserTextOperationV1::SetAttributeUserText {
                return None;
            }
            let trimmed = strip(raw);
            let (name, value) = trimmed.split_once('=')?;
            if !name.trim().eq_ignore_ascii_case("attachto") {
                return None;
            }
            let val = value.trim();
            if val.eq_ignore_ascii_case("attributes") {
                Some(AttachToV1::Attributes)
            } else if val.eq_ignore_ascii_case("object") {
                Some(AttachToV1::Object)
            } else {
                None
            }
        }

        fn make_prompt_step(
            &self,
            correlation: CorrelationV1,
            diagnostic: Option<ErrorV1>,
        ) -> StepV1 {
            let (prompt, actions) = match &self.phase {
                Phase::AwaitObject => (
                    FamilyPromptV1::SelectObject {
                        operation: self.operation,
                        prompt: PROMPT_SELECT_OBJECT.to_owned(),
                        attach_to: self.attach_to,
                    },
                    match self.operation {
                        AttributeUserTextOperationV1::SetAttributeUserText => vec![
                            ActionV1::AttachToAttributes,
                            ActionV1::AttachToObject,
                            ActionV1::Cancel,
                        ],
                        AttributeUserTextOperationV1::GetAttributeUserText => {
                            vec![ActionV1::Cancel]
                        }
                    },
                ),
                Phase::AwaitKey { object } => match self.operation {
                    AttributeUserTextOperationV1::SetAttributeUserText => (
                        FamilyPromptV1::SetKey {
                            object_id: object.object_id,
                            prompt: match self.attach_to {
                                AttachToV1::Attributes => PROMPT_SET_KEY_ATTRIBUTES.to_owned(),
                                AttachToV1::Object => PROMPT_SET_KEY_OBJECT.to_owned(),
                            },
                            attach_to: self.attach_to,
                        },
                        vec![
                            ActionV1::AttachToAttributes,
                            ActionV1::AttachToObject,
                            ActionV1::Cancel,
                        ],
                    ),
                    AttributeUserTextOperationV1::GetAttributeUserText => (
                        FamilyPromptV1::GetKey {
                            object_id: object.object_id,
                            prompt: PROMPT_GET_KEY.to_owned(),
                        },
                        vec![ActionV1::EnterQueryAll, ActionV1::Cancel],
                    ),
                },
                Phase::AwaitValue { object, key } => (
                    FamilyPromptV1::SetValue {
                        object_id: object.object_id,
                        key: key.clone(),
                        prompt: match self.attach_to {
                            AttachToV1::Attributes => PROMPT_SET_VALUE_ATTRIBUTES.to_owned(),
                            AttachToV1::Object => PROMPT_SET_VALUE_OBJECT.to_owned(),
                        },
                        attach_to: self.attach_to,
                    },
                    vec![
                        ActionV1::AttachToAttributes,
                        ActionV1::AttachToObject,
                        ActionV1::Cancel,
                    ],
                ),
                Phase::AwaitSetService { .. } | Phase::AwaitGetService { .. } | Phase::Closed => (
                    FamilyPromptV1::SelectObject {
                        operation: self.operation,
                        prompt: PROMPT_SELECT_OBJECT.to_owned(),
                        attach_to: self.attach_to,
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

        /// Currently selected `AttachTo` option.
        pub fn attach_to(&self) -> AttachToV1 {
            self.attach_to
        }

        /// Currently pending service request, if any.
        pub fn pending_service_request(&self) -> Option<&ServiceRequestV1> {
            match &self.phase {
                Phase::AwaitSetService { pending, .. } | Phase::AwaitGetService { pending, .. } => {
                    Some(pending)
                }
                Phase::AwaitObject
                | Phase::AwaitKey { .. }
                | Phase::AwaitValue { .. }
                | Phase::Closed => None,
            }
        }
    }

    fn validate_set_key_for_plan(key: &str, corr: Option<CorrelationV1>) -> Result<(), ErrorV1> {
        match classify_key(key) {
            KEY_EMPTY => Err(ErrorV1::new(
                ErrorCodeV1::EmptySetKey,
                corr,
                FamilyFieldV1::Key,
                MSG_EMPTY_SET_KEY,
                false,
            )),
            KEY_NUL_BYTE => Err(ErrorV1::new(
                ErrorCodeV1::EmptySetKey,
                corr,
                FamilyFieldV1::Key,
                MSG_NUL_SET_KEY,
                false,
            )),
            KEY_WHITESPACE_ONLY => Err(ErrorV1::new(
                ErrorCodeV1::EmptySetKey,
                corr,
                FamilyFieldV1::Key,
                MSG_WHITESPACE_SET_KEY,
                false,
            )),
            _ => Ok(()),
        }
    }

    fn validate_query_key_for_plan(key: &str, corr: Option<CorrelationV1>) -> Result<(), ErrorV1> {
        match classify_key(key) {
            KEY_EMPTY => Err(ErrorV1::new(
                ErrorCodeV1::EmptySetKey,
                corr,
                FamilyFieldV1::Key,
                "QueryOne plan requires a non-empty key",
                false,
            )),
            KEY_NUL_BYTE => Err(ErrorV1::new(
                ErrorCodeV1::EmptySetKey,
                corr,
                FamilyFieldV1::Key,
                MSG_NUL_SET_KEY,
                false,
            )),
            KEY_WHITESPACE_ONLY => Err(ErrorV1::new(
                ErrorCodeV1::EmptySetKey,
                corr,
                FamilyFieldV1::Key,
                MSG_WHITESPACE_SET_KEY,
                false,
            )),
            _ => Ok(()),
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
        if next > MAX_TOTAL_RECORDS_V1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!(
                    "total records {} exceeds MAX_TOTAL_RECORDS_V1 ({})",
                    next, MAX_TOTAL_RECORDS_V1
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
        if text.len() > MAX_TEXT_FIELD_BYTES_V1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!(
                    "text field length {} exceeds MAX_TEXT_FIELD_BYTES_V1 ({})",
                    text.len(),
                    MAX_TEXT_FIELD_BYTES_V1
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
        if next > MAX_AGGREGATE_PAYLOAD_BYTES_V1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!(
                    "aggregate payload bytes {} exceeds MAX_AGGREGATE_PAYLOAD_BYTES_V1 ({})",
                    next, MAX_AGGREGATE_PAYLOAD_BYTES_V1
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

    fn validate_entries(
        entries: &[AttributeTextEntryV1],
        total_records: &mut usize,
        aggregate_bytes: &mut usize,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        add_record_count(total_records, entries.len(), corr, field)?;
        for entry in entries {
            validate_text_field(&entry.key, aggregate_bytes, corr, field)?;
            validate_text_field(&entry.value, aggregate_bytes, corr, field)?;
        }
        Ok(())
    }

    fn validate_service_result(
        result: &FamilyServiceResultV1,
        records: &mut usize,
        payload_bytes: &mut usize,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        match result {
            FamilyServiceResultV1::AttributeTextRows { object_id, entries } => {
                if *object_id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "service reply object_id must be non-nil",
                        false,
                    ));
                }
                validate_entries(
                    entries,
                    records,
                    payload_bytes,
                    corr,
                    FamilyFieldV1::ServiceReply,
                )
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
                    payload_bytes,
                    corr,
                    FamilyFieldV1::ServiceReply,
                )
            }
        }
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
                ParsedInputV1::Key(key) => {
                    validate_text_field(key, &mut payload_bytes, corr, FamilyFieldV1::Key)?;
                }
                ParsedInputV1::Value(val) => {
                    validate_text_field(val, &mut payload_bytes, corr, FamilyFieldV1::Value)?;
                }
                ParsedInputV1::Select(operands) | ParsedInputV1::ObjectSelection(operands) => {
                    validate_operands(operands, &mut records, corr)?;
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::AttachTo(_)
                | ParsedInputV1::EnterQueryAll => {}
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
                validate_service_result(&reply.result, &mut records, &mut payload_bytes, corr)?;
            }
        }
        Ok(())
    }
}
