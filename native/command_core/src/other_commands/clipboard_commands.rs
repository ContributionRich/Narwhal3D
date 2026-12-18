//! Offline V1 acknowledged ordering plans for `CopyToClipboard`, `Cut`, and `Paste` (#723).
//!
//! Public source authority: `narwhal3d/commands.py` (`CopyToClipboardCmd`, `CutCmd`, `PasteCmd`)
//! at `6dae8c8e8f567e2dec55b26aee3890494b31a4ec`, plus `native/command_core/src/protocol.rs`
//! (`Descriptor` / `Descriptor::validate`). Compatibility choices not documented by the
//! reference CAD application are explicitly marked `OURS:`.
//!
//! This module is a pure-Rust, offline command-state and planning foundation local to
//! `command_core`. External envelope serialization (`application_core::clipboard_envelope`),
//! document fragment encode/decode, and OS clipboard writes are modeled strictly as typed
//! service requests and correlated `ServiceReplyV1` facts (`EncodeFragment -> WriteClipboard ->
//! DeleteSources` for `Cut`, `EncodeFragment -> WriteClipboard` for `CopyToClipboard`, and
//! `DecodeFragment -> StagePaste` for `Paste`). Runtime activation, OS clipboard bridges, and
//! Python retirement remain deferred.

/// Version 1 offline Rust contract for `CopyToClipboard` / `Cut` / `Paste`.
pub mod v1 {
    use crate::protocol::{Descriptor, StepKind};
    use std::collections::{BTreeMap, BTreeSet};

    /// Required V1 schema version for all inputs, events, service messages, steps, plans, and errors.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum total records across
    /// nested operand, component, source-ID, paste-output, and consume-ID lists.
    pub const MAX_TOTAL_RECORDS: usize = 65_536;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS V1 derived source-selection bound for `CopyToClipboard`: each selected source
    /// occupies 2 records in `PlanV1` (`expected_operands` + `source_ids`), so at most
    /// `MAX_TOTAL_RECORDS / 2` (32,768) sources fit in a complete copy plan.
    pub const MAX_COPY_SOURCES_V1: usize = MAX_TOTAL_RECORDS / 2;

    /// OURS V1 derived source-selection bound for `Cut`: each selected source occupies
    /// 3 records in `PlanV1` (`expected_operands` + `source_ids` + `consume_ids`), so at most
    /// `MAX_TOTAL_RECORDS / 3` (21,845) sources fit in a complete cut plan.
    pub const MAX_CUT_SOURCES_V1: usize = MAX_TOTAL_RECORDS / 3;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum UTF-8 byte length for any
    /// individual text field.
    pub const MAX_TEXT_FIELD_BYTES: usize = 16_384;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum aggregate byte length across
    /// text, blob, fragment, and exact-reference token payloads in one envelope.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES: usize = 33_554_432;

    /// MEASURED (`narwhal3d/commands.py:CopyToClipboardCmd`): selection prompt for `CopyToClipboard`.
    pub const PROMPT_COPY_TO_CLIPBOARD: &str = "Select objects to copy:";

    /// MEASURED (`narwhal3d/commands.py:CutCmd`): selection prompt for `Cut`.
    pub const PROMPT_CUT: &str = "Select objects to cut:";

    /// MEASURED (`narwhal3d/commands.py:PasteCmd`, `research_preview_14` R9 Paste):
    /// message emitted when the clipboard is empty.
    pub const MSG_PASTE_EMPTY_CLIPBOARD: &str =
        "Unable to paste, no objects, images or text on the clipboard.";

    /// MEASURED (`narwhal3d/commands.py:CutCmd`): diagnostic clause confirming no sources
    /// were deleted when clipboard write fails.
    pub const MSG_CUT_NO_OBJECTS_DELETED: &str = "no objects were deleted";

    /// Three-dimensional point or axis vector in model coordinates.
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

    /// Geometry kind an [`ExactRefV1`] token denotes.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum GeometryKindV1 {
        Surface,
        Polysurface,
        Solid,
        Curve,
    }

    /// Authority that produced the exact geometry behind an [`ExactRefV1`] token.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExactAuthorityV1 {
        OcctMasterWithRecipe,
        ExactNurbsWithRecipe,
        ExactPlanarWithRecipe,
    }

    /// Owned, bounded service reference to exact geometry plus typed exactness facts.
    ///
    /// A token is never assumed exact on its own: `Paste` rejects empty tokens and
    /// `recipe_valid == false` with [`ErrorCodeV1::ExactFragmentRefused`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
    }

    /// Already-resolved curve point and tangent facts (no curve solver is run here).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CurveFrameFactsV1 {
        pub curve: OperandRefV1,
        pub point: Point3,
        pub tangent: Point3,
    }

    /// Clipboard command family operation.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ClipboardOperationV1 {
        CopyToClipboard,
        Cut,
        Paste,
    }

    impl ClipboardOperationV1 {
        /// Canonical command name (MEASURED from `narwhal3d/commands.py`).
        pub const fn command_name(self) -> &'static str {
            match self {
                Self::CopyToClipboard => "CopyToClipboard",
                Self::Cut => "Cut",
                Self::Paste => "Paste",
            }
        }

        /// Builds the `protocol::Descriptor` for this operation so prompt text,
        /// preselection allowance, and empty-set cancellation match `commands.py`.
        pub fn descriptor(self) -> Descriptor {
            match self {
                Self::CopyToClipboard => Descriptor {
                    name: self.command_name().to_owned(),
                    steps: vec![(PROMPT_COPY_TO_CLIPBOARD.to_owned(), StepKind::ObjectsMulti)],
                    variable_points: false,
                    options: Vec::new(),
                    preselect_names: 1,
                    cancel_on_empty_set: true,
                    silent_empty_cancel: false,
                    mode_switches: Vec::new(),
                    step_options: Vec::new(),
                },
                Self::Cut => Descriptor {
                    name: self.command_name().to_owned(),
                    steps: vec![(PROMPT_CUT.to_owned(), StepKind::ObjectsMulti)],
                    variable_points: false,
                    options: Vec::new(),
                    preselect_names: 1,
                    cancel_on_empty_set: true,
                    silent_empty_cancel: false,
                    mode_switches: Vec::new(),
                    step_options: Vec::new(),
                },
                Self::Paste => Descriptor {
                    name: self.command_name().to_owned(),
                    steps: Vec::new(),
                    variable_points: false,
                    options: Vec::new(),
                    preselect_names: 0,
                    cancel_on_empty_set: false,
                    silent_empty_cancel: false,
                    mode_switches: Vec::new(),
                    step_options: Vec::new(),
                },
            }
        }

        fn max_sources(self) -> usize {
            match self {
                Self::CopyToClipboard => MAX_COPY_SOURCES_V1,
                Self::Cut => MAX_CUT_SOURCES_V1,
                Self::Paste => 0,
            }
        }
    }

    /// Family-specific initial snapshot for `CopyToClipboard`, `Cut`, or `Paste`.
    ///
    /// Carries no OS clipboard handles; the fragment envelope codec and clipboard
    /// transport are external services driven through [`ServiceRequestV1`] and [`ServiceReplyV1`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyInputV1 {
        pub operation: ClipboardOperationV1,
        pub ordered_object_refs: Vec<OperandRefV1>,
        pub clipboard_snapshot: Option<Vec<u8>>,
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

    /// Family-typed selection/confirmation/cancellation actions for `EventV1`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyOptionActionV1 {
        ObjectSelection(Vec<OperandRefV1>),
        ConfirmSelection,
        Cancel,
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
        EncodeFragment,
        WriteClipboard,
        DecodeFragment,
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

    /// Typed clipboard/fragment service requests emitted via [`StepOutcomeV1::AwaitService`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum ClipboardServiceRequestV1 {
        EncodeFragment { source_ids: Vec<ObjectIdV1> },
        WriteClipboard { encoded_fragment: Vec<u8> },
        DecodeFragment { bytes: Vec<u8> },
    }

    /// Family service request alias matching the V1 contract.
    pub type FamilyServiceRequestV1 = ClipboardServiceRequestV1;

    /// Versioned service request emitted via [`StepOutcomeV1::AwaitService`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Typed service reply payloads returned by external clipboard/fragment services.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceResultV1 {
        Encoded {
            fragment: Vec<u8>,
        },
        WriteAcknowledged {
            written: bool,
            reason: Option<ErrorV1>,
        },
        Decoded {
            fragment_ref: Vec<u8>,
            exact_objects: Vec<ExactRefV1>,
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

    /// Prompt snapshot emitted while awaiting object selection for `CopyToClipboard` or `Cut`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyPromptV1 {
        pub operation: ClipboardOperationV1,
        pub text: String,
        pub staged_ids: Vec<ObjectIdV1>,
    }

    /// Declared source-compatible session actions offered at the selection prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        ObjectSelection,
        ConfirmSelection,
        Cancel,
    }

    /// Reasons a clipboard session completes with no plan and no document change.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        /// OURS: non-silent empty-selection cancellation carries a diagnostic message
        /// matching `Descriptor { silent_empty_cancel: false }`.
        EmptySelection { message: String },
    }

    /// Document history-record intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Family-specific immutable clipboard plan payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPlanV1 {
        ClipboardCommand {
            operation: ClipboardOperationV1,
            source_ids: Vec<ObjectIdV1>,
            encoded_or_decoded_fragment_ref: Vec<u8>,
            write_ack_request: Option<u64>,
            paste_outputs: Vec<ExactRefV1>,
            fresh_id_count: u32,
        },
    }

    /// Immutable, versioned execution intent emitted on [`StepOutcomeV1::Ready`].
    ///
    /// Never allocates production document IDs and never claims host publication.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<ObjectIdV1>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    /// Typed error codes for structural, correlation, service, and clipboard-family rejections.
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
        ClipboardWriteFailed,
        ClipboardEmpty,
        InvalidFragment,
        ExactFragmentRefused,
    }

    /// Field discriminator identifying which part of an envelope or state triggered an error.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Session,
        Correlation,
        Operands,
        OrderedObjectRefs,
        ClipboardSnapshot,
        Frame,
        EventValue,
        ServiceReply,
        Fragment,
        ExactObjects,
        Plan,
        ConsumeIds,
    }

    /// Versioned structured error returned on rejection or explicit refusal outcomes.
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
    enum Phase {
        AwaitSelection {
            staged_operands: Vec<OperandRefV1>,
            known_revisions: BTreeMap<ObjectIdV1, u64>,
        },
        AwaitEncode {
            pending: ServiceRequestV1,
            source_operands: Vec<OperandRefV1>,
            source_ids: Vec<ObjectIdV1>,
        },
        AwaitWriteClipboard {
            pending: ServiceRequestV1,
            source_operands: Vec<OperandRefV1>,
            source_ids: Vec<ObjectIdV1>,
            encoded_fragment: Vec<u8>,
        },
        AwaitDecode {
            pending: ServiceRequestV1,
        },
        Closed,
    }

    /// Offline V1 state machine for `CopyToClipboard`, `Cut`, and `Paste`.
    ///
    /// Each `Session` owns its own request watermark and service-request counter;
    /// independent sessions share no mutable state.
    ///
    /// OURS: callers/dispatchers must allocate distinct nonzero `session_id` values across
    /// cancel-and-reopen boundaries so delayed replies from a cancelled session can never
    /// be routed to a new session instance.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        operation: ClipboardOperationV1,
        prompt_text: String,
        paste_operands: Vec<OperandRefV1>,
        paste_operand_records: usize,
        phase: Phase,
    }

    impl PlanV1 {
        /// Validates all V1 structural, version, identity, bounds, exactness, and
        /// operation-specific ordering invariants.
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

            let mut records = 0usize;
            let mut payload_bytes = 0usize;
            validate_operands(
                &self.expected_operands,
                &mut records,
                corr,
                FamilyFieldV1::Operands,
            )?;
            let mut expected_ids = Vec::with_capacity(self.expected_operands.len());
            let mut seen_expected = BTreeSet::new();
            for op in &self.expected_operands {
                if !seen_expected.insert(op.object_id) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Operands,
                        "expected_operands must not contain duplicate object IDs",
                        false,
                    ));
                }
                expected_ids.push(op.object_id);
            }

            add_record_count(
                &mut records,
                self.consume_ids.len(),
                corr,
                FamilyFieldV1::ConsumeIds,
            )?;
            let mut seen_consume = BTreeSet::new();
            for &id in &self.consume_ids {
                if id == [0u8; 16] || !seen_consume.insert(id) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ConsumeIds,
                        "consume_ids must be non-nil and unique",
                        false,
                    ));
                }
            }

            let FamilyPlanV1::ClipboardCommand {
                operation,
                source_ids,
                encoded_or_decoded_fragment_ref,
                write_ack_request,
                paste_outputs,
                fresh_id_count,
            } = &self.family;

            add_record_count(&mut records, source_ids.len(), corr, FamilyFieldV1::Plan)?;
            let mut seen_sources = BTreeSet::new();
            for &id in source_ids {
                if id == [0u8; 16] || !seen_sources.insert(id) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Plan,
                        "plan source_ids must be non-nil and unique",
                        false,
                    ));
                }
            }

            if encoded_or_decoded_fragment_ref.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidFragment,
                    corr,
                    FamilyFieldV1::Fragment,
                    "clipboard plan requires a non-empty fragment reference",
                    false,
                ));
            }
            add_payload_bytes(
                &mut payload_bytes,
                encoded_or_decoded_fragment_ref.len(),
                corr,
                FamilyFieldV1::Fragment,
            )?;

            add_record_count(
                &mut records,
                paste_outputs.len(),
                corr,
                FamilyFieldV1::ExactObjects,
            )?;
            if paste_outputs.len() > MAX_OUTPUT_INSTANCES
                || (*fresh_id_count as usize) > MAX_OUTPUT_INSTANCES
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::ExactObjects,
                    format!(
                        "planned output instances exceed MAX_OUTPUT_INSTANCES ({MAX_OUTPUT_INSTANCES})"
                    ),
                    false,
                ));
            }
            for exact in paste_outputs {
                add_payload_bytes(
                    &mut payload_bytes,
                    exact.token.len(),
                    corr,
                    FamilyFieldV1::ExactObjects,
                )?;
                if exact.token.is_empty() || !exact.recipe_valid {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::ExactFragmentRefused,
                        corr,
                        FamilyFieldV1::ExactObjects,
                        "paste output exact reference must carry a non-empty token and valid recipe",
                        false,
                    ));
                }
            }

            match operation {
                ClipboardOperationV1::CopyToClipboard => {
                    if self.history_intent != HistoryIntentV1::NoNewRecord {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "CopyToClipboard plan must request HistoryIntentV1::NoNewRecord",
                            false,
                        ));
                    }
                    if !self.consume_ids.is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::ConsumeIds,
                            "CopyToClipboard plan must have empty consume_ids",
                            false,
                        ));
                    }
                    if source_ids.is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "CopyToClipboard plan requires at least one source_id",
                            false,
                        ));
                    }
                    if self
                        .expected_operands
                        .iter()
                        .any(|op| op.component.is_some())
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Operands,
                            "CopyToClipboard plan operands must reference whole objects",
                            false,
                        ));
                    }
                    if expected_ids != *source_ids {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Operands,
                            "CopyToClipboard expected_operands must match source_ids in order",
                            false,
                        ));
                    }
                    if !matches!(write_ack_request, Some(id) if *id > 0) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ClipboardWriteFailed,
                            corr,
                            FamilyFieldV1::Plan,
                            "CopyToClipboard plan requires an acknowledged write_ack_request",
                            false,
                        ));
                    }
                    if !paste_outputs.is_empty() || *fresh_id_count != 0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "CopyToClipboard plan must emit zero paste outputs",
                            false,
                        ));
                    }
                }
                ClipboardOperationV1::Cut => {
                    if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "Cut plan requires HistoryIntentV1::ExistingSingleRecordOnApply",
                            false,
                        ));
                    }
                    if source_ids.is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "Cut plan requires at least one source_id",
                            false,
                        ));
                    }
                    if self
                        .expected_operands
                        .iter()
                        .any(|op| op.component.is_some())
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Operands,
                            "Cut plan operands must reference whole objects",
                            false,
                        ));
                    }
                    if expected_ids != *source_ids {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Operands,
                            "Cut expected_operands must match source_ids in order",
                            false,
                        ));
                    }
                    if !matches!(write_ack_request, Some(id) if *id > 0) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ClipboardWriteFailed,
                            corr,
                            FamilyFieldV1::Plan,
                            "Cut plan requires an acknowledged write_ack_request before deletion",
                            false,
                        ));
                    }
                    if self.consume_ids != *source_ids {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ClipboardWriteFailed,
                            corr,
                            FamilyFieldV1::ConsumeIds,
                            "Cut consume_ids must equal source_ids after write acknowledgement",
                            false,
                        ));
                    }
                    if !paste_outputs.is_empty() || *fresh_id_count != 0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "Cut plan must emit zero paste outputs",
                            false,
                        ));
                    }
                }
                ClipboardOperationV1::Paste => {
                    if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "Paste plan requires HistoryIntentV1::ExistingSingleRecordOnApply",
                            false,
                        ));
                    }
                    if !self.consume_ids.is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::ConsumeIds,
                            "Paste plan must have empty consume_ids",
                            false,
                        ));
                    }
                    if !source_ids.is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "Paste plan must have empty source_ids",
                            false,
                        ));
                    }
                    if write_ack_request.is_some() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "Paste plan must not carry write_ack_request",
                            false,
                        ));
                    }
                    if paste_outputs.is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidFragment,
                            corr,
                            FamilyFieldV1::ExactObjects,
                            "Paste plan must contain at least one exact output",
                            false,
                        ));
                    }
                    if (*fresh_id_count as usize) != paste_outputs.len() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::ExactObjects,
                            "Paste fresh_id_count must equal paste_outputs.len()",
                            false,
                        ));
                    }
                }
            }

            Ok(())
        }
    }

    impl Session {
        /// Validates the complete V1 initial snapshot and starts a clipboard session.
        ///
        /// - `CopyToClipboard` / `Cut`: if `ordered_object_refs` is non-empty, immediately
        ///   emits `AwaitService(EncodeFragment)`; otherwise emits `AwaitInput` using the
        ///   `protocol::Descriptor` prompt.
        /// - `Paste`: if `clipboard_snapshot` is `None` or empty, closes immediately with
        ///   `Refused(ClipboardEmpty, terminal: true)`; otherwise emits `AwaitService(DecodeFragment)`.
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
            validate_operands(&input.operands, &mut records, corr, FamilyFieldV1::Operands)?;
            let paste_operand_records = records;
            validate_operands(
                &input.family.ordered_object_refs,
                &mut records,
                corr,
                FamilyFieldV1::OrderedObjectRefs,
            )?;
            if let Some(snapshot) = &input.family.clipboard_snapshot {
                add_payload_bytes(
                    &mut payload_bytes,
                    snapshot.len(),
                    corr,
                    FamilyFieldV1::ClipboardSnapshot,
                )?;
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

            let operation = input.family.operation;
            let descriptor = operation.descriptor();
            if descriptor.validate().is_err() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Session,
                    "internal descriptor validation failed",
                    false,
                ));
            }
            let prompt_text = descriptor
                .steps
                .first()
                .map(|(text, _)| text.clone())
                .unwrap_or_default();

            let mut known_revisions = BTreeMap::new();
            record_operand_revisions(&input.operands, &mut known_revisions, corr)?;
            record_operand_revisions(
                &input.family.ordered_object_refs,
                &mut known_revisions,
                corr,
            )?;

            let mut session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                operation,
                prompt_text,
                paste_operands: if operation == ClipboardOperationV1::Paste {
                    input.operands
                } else {
                    Vec::new()
                },
                paste_operand_records,
                phase: Phase::Closed,
            };

            match operation {
                ClipboardOperationV1::Paste => {
                    let mut seen_paste_ids = BTreeSet::new();
                    for op in &session.paste_operands {
                        if !seen_paste_ids.insert(op.object_id) {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Operands,
                                "Paste input operands must not contain duplicate object IDs",
                                false,
                            ));
                        }
                    }
                    if session.paste_operand_records >= MAX_TOTAL_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Operands,
                            format!(
                                "Paste input operand records {} leaves no room for decoded output within MAX_TOTAL_RECORDS ({MAX_TOTAL_RECORDS})",
                                session.paste_operand_records
                            ),
                            false,
                        ));
                    }
                    let bytes = match input.family.clipboard_snapshot {
                        Some(bytes) if !bytes.is_empty() => bytes,
                        _ => {
                            let error = ErrorV1::new(
                                ErrorCodeV1::ClipboardEmpty,
                                corr,
                                FamilyFieldV1::ClipboardSnapshot,
                                MSG_PASTE_EMPTY_CLIPBOARD,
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
                    };
                    let request = session.issue_decode_request(bytes, corr)?;
                    Ok((
                        session,
                        StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: input.correlation,
                            outcome: StepOutcomeV1::AwaitService { request },
                        },
                    ))
                }
                ClipboardOperationV1::CopyToClipboard | ClipboardOperationV1::Cut => {
                    for op in &input.family.ordered_object_refs {
                        if op.component.is_some() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::UnsupportedRoute,
                                corr,
                                FamilyFieldV1::OrderedObjectRefs,
                                "sub-object components cannot be copied or cut independently",
                                false,
                            ));
                        }
                    }
                    let preselected = deduplicate_operands(&input.family.ordered_object_refs);
                    if preselected.is_empty() {
                        session.phase = Phase::AwaitSelection {
                            staged_operands: Vec::new(),
                            known_revisions,
                        };
                        let prompt = session.prompt_snapshot(&[]);
                        return Ok((
                            session,
                            StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation: input.correlation,
                                outcome: StepOutcomeV1::AwaitInput {
                                    prompt,
                                    diagnostic: None,
                                    actions: default_selection_actions(),
                                },
                            },
                        ));
                    }

                    let max_sources = operation.max_sources();
                    if preselected.len() > max_sources {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::OrderedObjectRefs,
                            format!(
                                "{} source count {} exceeds V1 plan bound ({})",
                                operation.command_name(),
                                preselected.len(),
                                max_sources
                            ),
                            false,
                        ));
                    }
                    let request = session.issue_encode_request(preselected, corr)?;
                    Ok((
                        session,
                        StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: input.correlation,
                            outcome: StepOutcomeV1::AwaitService { request },
                        },
                    ))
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

            // 2. Validate event envelope schema_version, bounds, and finiteness before identity/sequence.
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

            // 4. Dispatch by current phase. Mutate self only after all validation checks pass.
            match &self.phase {
                Phase::Closed => Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    corr,
                    FamilyFieldV1::Session,
                    "session is already complete",
                    false,
                )),
                Phase::AwaitSelection { .. } => self.feed_selection(event),
                Phase::AwaitEncode { .. } => self.feed_encode_reply(event),
                Phase::AwaitWriteClipboard { .. } => self.feed_write_reply(event),
                Phase::AwaitDecode { .. } => self.feed_decode_reply(event),
            }
        }

        /// Returns whether the session has reached a terminal state.
        pub fn is_closed(&self) -> bool {
            matches!(self.phase, Phase::Closed)
        }

        /// Bound document revision.
        pub const fn document_revision(&self) -> u64 {
            self.document_revision
        }

        /// Last accepted request identifier watermark.
        pub const fn last_request_id(&self) -> u64 {
            self.last_request_id
        }

        /// Currently pending service request, if the session is awaiting a service reply.
        pub fn pending_service_request(&self) -> Option<&ServiceRequestV1> {
            match &self.phase {
                Phase::AwaitEncode { pending, .. }
                | Phase::AwaitWriteClipboard { pending, .. }
                | Phase::AwaitDecode { pending } => Some(pending),
                Phase::AwaitSelection { .. } | Phase::Closed => None,
            }
        }

        fn prompt_snapshot(&self, staged_operands: &[OperandRefV1]) -> FamilyPromptV1 {
            FamilyPromptV1 {
                operation: self.operation,
                text: self.prompt_text.clone(),
                staged_ids: staged_operands.iter().map(|op| op.object_id).collect(),
            }
        }

        fn issue_encode_request(
            &mut self,
            source_operands: Vec<OperandRefV1>,
            corr: Option<CorrelationV1>,
        ) -> Result<ServiceRequestV1, ErrorV1> {
            let service_request_id = self.allocate_service_request_id(corr)?;
            let source_ids: Vec<ObjectIdV1> =
                source_operands.iter().map(|op| op.object_id).collect();
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.document_revision,
                    kind: FamilyServiceKindV1::EncodeFragment,
                },
                request: ClipboardServiceRequestV1::EncodeFragment {
                    source_ids: source_ids.clone(),
                },
            };
            self.phase = Phase::AwaitEncode {
                pending: request.clone(),
                source_operands,
                source_ids,
            };
            Ok(request)
        }

        fn issue_write_request(
            &mut self,
            source_operands: Vec<OperandRefV1>,
            source_ids: Vec<ObjectIdV1>,
            encoded_fragment: Vec<u8>,
            corr: Option<CorrelationV1>,
        ) -> Result<ServiceRequestV1, ErrorV1> {
            let service_request_id = self.allocate_service_request_id(corr)?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.document_revision,
                    kind: FamilyServiceKindV1::WriteClipboard,
                },
                request: ClipboardServiceRequestV1::WriteClipboard {
                    encoded_fragment: encoded_fragment.clone(),
                },
            };
            self.phase = Phase::AwaitWriteClipboard {
                pending: request.clone(),
                source_operands,
                source_ids,
                encoded_fragment,
            };
            Ok(request)
        }

        fn issue_decode_request(
            &mut self,
            bytes: Vec<u8>,
            corr: Option<CorrelationV1>,
        ) -> Result<ServiceRequestV1, ErrorV1> {
            let service_request_id = self.allocate_service_request_id(corr)?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.document_revision,
                    kind: FamilyServiceKindV1::DecodeFragment,
                },
                request: ClipboardServiceRequestV1::DecodeFragment { bytes },
            };
            self.phase = Phase::AwaitDecode {
                pending: request.clone(),
            };
            Ok(request)
        }

        fn allocate_service_request_id(
            &mut self,
            corr: Option<CorrelationV1>,
        ) -> Result<u64, ErrorV1> {
            let id = self.next_service_request_id;
            let next = id.checked_add(1).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Session,
                    "service_request_id counter overflow",
                    false,
                )
            })?;
            self.next_service_request_id = next;
            Ok(id)
        }

        fn feed_selection(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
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

            let (staged_operands, known_revisions) = match &self.phase {
                Phase::AwaitSelection {
                    staged_operands,
                    known_revisions,
                } => (staged_operands.clone(), known_revisions.clone()),
                _ => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::AlreadyComplete,
                        corr,
                        FamilyFieldV1::Session,
                        "session is not awaiting object selection",
                        false,
                    ));
                }
            };

            match parsed {
                ParsedInputV1::Cancel | ParsedInputV1::Family(FamilyOptionActionV1::Cancel) => {
                    self.last_request_id = event.correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    })
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection) => {
                    if staged_operands.is_empty() {
                        self.last_request_id = event.correlation.request_id;
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: event.correlation,
                            outcome: StepOutcomeV1::NoChange {
                                reason: FamilyNoChangeV1::EmptySelection {
                                    message: format!(
                                        "{}: nothing selected",
                                        self.operation.command_name()
                                    ),
                                },
                            },
                        });
                    }
                    let request = self.issue_encode_request(staged_operands, corr)?;
                    self.last_request_id = event.correlation.request_id;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::AwaitService { request },
                    })
                }
                ParsedInputV1::Select(operands)
                | ParsedInputV1::Family(FamilyOptionActionV1::ObjectSelection(operands)) => {
                    if operands.is_empty() {
                        self.last_request_id = event.correlation.request_id;
                        let diagnostic = ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::EventValue,
                            "selection contained no objects",
                            true,
                        );
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: event.correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.prompt_snapshot(&staged_operands),
                                diagnostic: Some(diagnostic),
                                actions: default_selection_actions(),
                            },
                        });
                    }
                    for op in &operands {
                        if op.component.is_some() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::UnsupportedRoute,
                                corr,
                                FamilyFieldV1::EventValue,
                                "sub-object components cannot be copied or cut independently",
                                false,
                            ));
                        }
                    }

                    let mut next_revisions = known_revisions;
                    record_operand_revisions(&operands, &mut next_revisions, corr)?;

                    let mut next_staged = staged_operands;
                    let mut seen: BTreeSet<ObjectIdV1> =
                        next_staged.iter().map(|op| op.object_id).collect();
                    for op in operands {
                        if seen.insert(op.object_id) {
                            next_staged.push(op);
                        }
                    }

                    let max_sources = self.operation.max_sources();
                    if next_staged.len() > max_sources {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::EventValue,
                            format!(
                                "{} staged selection {} exceeds V1 plan bound ({})",
                                self.operation.command_name(),
                                next_staged.len(),
                                max_sources
                            ),
                            false,
                        ));
                    }

                    self.last_request_id = event.correlation.request_id;
                    let prompt = self.prompt_snapshot(&next_staged);
                    self.phase = Phase::AwaitSelection {
                        staged_operands: next_staged,
                        known_revisions: next_revisions,
                    };
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt,
                            diagnostic: None,
                            actions: default_selection_actions(),
                        },
                    })
                }
                ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) | ParsedInputV1::Text(_) => {
                    self.last_request_id = event.correlation.request_id;
                    let diagnostic = ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::EventValue,
                        format!(
                            "{}: select objects or press Enter to continue",
                            self.operation.command_name()
                        ),
                        true,
                    );
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.prompt_snapshot(&staged_operands),
                            diagnostic: Some(diagnostic),
                            actions: default_selection_actions(),
                        },
                    })
                }
            }
        }

        fn feed_encode_reply(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let (pending, source_operands, source_ids) = match &self.phase {
                Phase::AwaitEncode {
                    pending,
                    source_operands,
                    source_ids,
                } => (pending.clone(), source_operands.clone(), source_ids.clone()),
                _ => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::AlreadyComplete,
                        corr,
                        FamilyFieldV1::Session,
                        "session is not awaiting EncodeFragment reply",
                        false,
                    ));
                }
            };

            let reply = match extract_service_reply(event.value, &pending, corr)? {
                ReplyOrCancel::Cancel => {
                    self.last_request_id = event.correlation.request_id;
                    self.phase = Phase::Closed;
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    });
                }
                ReplyOrCancel::Reply(reply) => reply,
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
                FamilyServiceResultV1::Encoded { fragment } => {
                    if fragment.is_empty() {
                        self.last_request_id = event.correlation.request_id;
                        self.phase = Phase::Closed;
                        let error = ErrorV1::new(
                            ErrorCodeV1::InvalidFragment,
                            corr,
                            FamilyFieldV1::Fragment,
                            format!(
                                "{}: encoded clipboard fragment was empty",
                                self.operation.command_name()
                            ),
                            false,
                        );
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: event.correlation,
                            outcome: StepOutcomeV1::Refused {
                                error,
                                terminal: true,
                            },
                        });
                    }
                    let request =
                        self.issue_write_request(source_operands, source_ids, fragment, corr)?;
                    self.last_request_id = event.correlation.request_id;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::AwaitService { request },
                    })
                }
                FamilyServiceResultV1::WriteAcknowledged { .. }
                | FamilyServiceResultV1::Decoded { .. } => Err(ErrorV1::new(
                    ErrorCodeV1::ReplyMismatch,
                    corr,
                    FamilyFieldV1::ServiceReply,
                    "service reply payload variant does not match EncodeFragment request",
                    false,
                )),
            }
        }

        fn feed_write_reply(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let (pending, source_operands, source_ids, encoded_fragment) = match &self.phase {
                Phase::AwaitWriteClipboard {
                    pending,
                    source_operands,
                    source_ids,
                    encoded_fragment,
                } => (
                    pending.clone(),
                    source_operands.clone(),
                    source_ids.clone(),
                    encoded_fragment.clone(),
                ),
                _ => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::AlreadyComplete,
                        corr,
                        FamilyFieldV1::Session,
                        "session is not awaiting WriteClipboard reply",
                        false,
                    ));
                }
            };

            let reply = match extract_service_reply(event.value, &pending, corr)? {
                ReplyOrCancel::Cancel => {
                    self.last_request_id = event.correlation.request_id;
                    self.phase = Phase::Closed;
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    });
                }
                ReplyOrCancel::Reply(reply) => reply,
            };

            match reply.result {
                FamilyServiceResultV1::NamedRefusal { mut error } => {
                    if self.operation == ClipboardOperationV1::Cut
                        && !error.diagnostic.contains(MSG_CUT_NO_OBJECTS_DELETED)
                    {
                        error.diagnostic = format_bounded_diagnostic(
                            "",
                            &error.diagnostic,
                            &format!("; {MSG_CUT_NO_OBJECTS_DELETED}"),
                        );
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
                FamilyServiceResultV1::WriteAcknowledged { written, reason } => {
                    if written && reason.is_some() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            corr,
                            FamilyFieldV1::ServiceReply,
                            "WriteAcknowledged with written=true must not carry a failure reason",
                            false,
                        ));
                    }
                    if !written {
                        let detail = reason
                            .as_ref()
                            .map(|r| r.diagnostic.as_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or("clipboard write was refused");
                        let diagnostic = if self.operation == ClipboardOperationV1::Cut {
                            format_bounded_diagnostic(
                                "Cut: ",
                                detail,
                                &format!("; {MSG_CUT_NO_OBJECTS_DELETED}"),
                            )
                        } else {
                            format_bounded_diagnostic(
                                &format!("{}: ", self.operation.command_name()),
                                detail,
                                "",
                            )
                        };
                        let error = ErrorV1::new(
                            ErrorCodeV1::ClipboardWriteFailed,
                            corr,
                            FamilyFieldV1::ServiceReply,
                            diagnostic,
                            false,
                        );
                        self.last_request_id = event.correlation.request_id;
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: event.correlation,
                            outcome: StepOutcomeV1::Refused {
                                error,
                                terminal: true,
                            },
                        });
                    }

                    // DeleteSources (for Cut) is scheduled ONLY after written == true.
                    let (consume_ids, history_intent) = match self.operation {
                        ClipboardOperationV1::Cut => (
                            source_ids.clone(),
                            HistoryIntentV1::ExistingSingleRecordOnApply,
                        ),
                        ClipboardOperationV1::CopyToClipboard => {
                            (Vec::new(), HistoryIntentV1::NoNewRecord)
                        }
                        ClipboardOperationV1::Paste => {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::UnsupportedRoute,
                                corr,
                                FamilyFieldV1::Session,
                                "Paste must not enter WriteClipboard phase",
                                false,
                            ));
                        }
                    };

                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        expected_operands: source_operands,
                        consume_ids,
                        history_intent,
                        family: FamilyPlanV1::ClipboardCommand {
                            operation: self.operation,
                            source_ids,
                            encoded_or_decoded_fragment_ref: encoded_fragment,
                            write_ack_request: Some(pending.correlation.service_request_id),
                            paste_outputs: Vec::new(),
                            fresh_id_count: 0,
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
                FamilyServiceResultV1::Encoded { .. } | FamilyServiceResultV1::Decoded { .. } => {
                    Err(ErrorV1::new(
                        ErrorCodeV1::ReplyMismatch,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "service reply payload variant does not match WriteClipboard request",
                        false,
                    ))
                }
            }
        }

        fn feed_decode_reply(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let pending = match &self.phase {
                Phase::AwaitDecode { pending } => pending.clone(),
                _ => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::AlreadyComplete,
                        corr,
                        FamilyFieldV1::Session,
                        "session is not awaiting DecodeFragment reply",
                        false,
                    ));
                }
            };

            let reply = match extract_service_reply(event.value, &pending, corr)? {
                ReplyOrCancel::Cancel => {
                    self.last_request_id = event.correlation.request_id;
                    self.phase = Phase::Closed;
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    });
                }
                ReplyOrCancel::Reply(reply) => reply,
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
                FamilyServiceResultV1::Decoded {
                    fragment_ref,
                    exact_objects,
                } => {
                    let total_plan_records = self
                        .paste_operand_records
                        .checked_add(exact_objects.len())
                        .ok_or_else(|| {
                            ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::ExactObjects,
                                "plan record count overflowed",
                                false,
                            )
                        })?;
                    if total_plan_records > MAX_TOTAL_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::ExactObjects,
                            format!(
                                "paste plan total records {} exceeds MAX_TOTAL_RECORDS ({})",
                                total_plan_records, MAX_TOTAL_RECORDS
                            ),
                            false,
                        ));
                    }

                    if fragment_ref.is_empty() || exact_objects.is_empty() {
                        self.last_request_id = event.correlation.request_id;
                        self.phase = Phase::Closed;
                        let error = ErrorV1::new(
                            ErrorCodeV1::InvalidFragment,
                            corr,
                            FamilyFieldV1::Fragment,
                            "Paste: clipboard fragment is malformed or contains no objects",
                            false,
                        );
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: event.correlation,
                            outcome: StepOutcomeV1::Refused {
                                error,
                                terminal: true,
                            },
                        });
                    }

                    for exact in &exact_objects {
                        if exact.token.is_empty() || !exact.recipe_valid {
                            self.last_request_id = event.correlation.request_id;
                            self.phase = Phase::Closed;
                            let error = ErrorV1::new(
                                ErrorCodeV1::ExactFragmentRefused,
                                corr,
                                FamilyFieldV1::ExactObjects,
                                "Paste: exact geometry recipe/token missing; faceted paste is refused",
                                false,
                            );
                            return Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation: event.correlation,
                                outcome: StepOutcomeV1::Refused {
                                    error,
                                    terminal: true,
                                },
                            });
                        }
                    }

                    let fresh_id_count =
                        to_u32_count(exact_objects.len(), corr, FamilyFieldV1::ExactObjects)?;
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        expected_operands: self.paste_operands.clone(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::ClipboardCommand {
                            operation: ClipboardOperationV1::Paste,
                            source_ids: Vec::new(),
                            encoded_or_decoded_fragment_ref: fragment_ref,
                            write_ack_request: None,
                            paste_outputs: exact_objects,
                            fresh_id_count,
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
                FamilyServiceResultV1::Encoded { .. }
                | FamilyServiceResultV1::WriteAcknowledged { .. } => Err(ErrorV1::new(
                    ErrorCodeV1::ReplyMismatch,
                    corr,
                    FamilyFieldV1::ServiceReply,
                    "service reply payload variant does not match DecodeFragment request",
                    false,
                )),
            }
        }
    }

    enum ReplyOrCancel {
        Cancel,
        Reply(ServiceReplyV1),
    }

    fn extract_service_reply(
        value: EventValueV1,
        pending: &ServiceRequestV1,
        corr: Option<CorrelationV1>,
    ) -> Result<ReplyOrCancel, ErrorV1> {
        let reply = match value {
            EventValueV1::Parsed(
                ParsedInputV1::Cancel | ParsedInputV1::Family(FamilyOptionActionV1::Cancel),
            ) => return Ok(ReplyOrCancel::Cancel),
            EventValueV1::Parsed(_) => {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::EventValue,
                    "session is awaiting a pending clipboard/fragment service reply",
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
                "service reply correlation does not match pending request",
                false,
            ));
        }

        Ok(ReplyOrCancel::Reply(reply))
    }

    fn default_selection_actions() -> Vec<ActionV1> {
        vec![
            ActionV1::ObjectSelection,
            ActionV1::ConfirmSelection,
            ActionV1::Cancel,
        ]
    }

    fn deduplicate_operands(operands: &[OperandRefV1]) -> Vec<OperandRefV1> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::with_capacity(operands.len());
        for op in operands {
            if seen.insert(op.object_id) {
                out.push(*op);
            }
        }
        out
    }

    fn record_operand_revisions(
        operands: &[OperandRefV1],
        known: &mut BTreeMap<ObjectIdV1, u64>,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        for op in operands {
            if let Some(&prev) = known.get(&op.object_id) {
                if prev != op.revision {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Operands,
                        "conflicting object revision for the same object ID",
                        false,
                    ));
                }
            } else {
                known.insert(op.object_id, op.revision);
            }
        }
        Ok(())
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
                format!("total records {next} exceeds MAX_TOTAL_RECORDS ({MAX_TOTAL_RECORDS})"),
                false,
            ));
        }
        *total = next;
        Ok(())
    }

    fn add_payload_bytes(
        aggregate_bytes: &mut usize,
        add: usize,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        let next = aggregate_bytes.checked_add(add).ok_or_else(|| {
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
        add_payload_bytes(aggregate_bytes, text.len(), corr, field)
    }

    fn validate_operands(
        operands: &[OperandRefV1],
        total_records: &mut usize,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        add_record_count(total_records, operands.len(), corr, field)?;
        for operand in operands {
            if operand.object_id == [0u8; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    field,
                    "operand object_id must be non-nil",
                    false,
                ));
            }
            if let Some(component) = &operand.component {
                add_record_count(total_records, 1, corr, field)?;
                if component.owner_id == [0u8; 16] {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        field,
                        "component owner_id must be non-nil",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_nested_error(
        error: &ErrorV1,
        aggregate_bytes: &mut usize,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if error.schema_version != SCHEMA_VERSION_V1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                corr,
                FamilyFieldV1::SchemaVersion,
                format!(
                    "unsupported nested error schema_version {} (expected {})",
                    error.schema_version, SCHEMA_VERSION_V1
                ),
                false,
            ));
        }
        validate_text_field(
            &error.diagnostic,
            aggregate_bytes,
            corr,
            FamilyFieldV1::ServiceReply,
        )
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
                ParsedInputV1::Select(operands)
                | ParsedInputV1::Family(FamilyOptionActionV1::ObjectSelection(operands)) => {
                    validate_operands(operands, &mut records, corr, FamilyFieldV1::EventValue)?;
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::Family(
                    FamilyOptionActionV1::ConfirmSelection | FamilyOptionActionV1::Cancel,
                ) => {}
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
                    FamilyServiceResultV1::Encoded { fragment } => {
                        add_payload_bytes(
                            &mut payload_bytes,
                            fragment.len(),
                            corr,
                            FamilyFieldV1::Fragment,
                        )?;
                    }
                    FamilyServiceResultV1::WriteAcknowledged { reason, .. } => {
                        if let Some(error) = reason {
                            validate_nested_error(error, &mut payload_bytes, corr)?;
                        }
                    }
                    FamilyServiceResultV1::Decoded {
                        fragment_ref,
                        exact_objects,
                    } => {
                        add_record_count(
                            &mut records,
                            exact_objects.len(),
                            corr,
                            FamilyFieldV1::ExactObjects,
                        )?;
                        if exact_objects.len() > MAX_OUTPUT_INSTANCES {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::ExactObjects,
                                format!(
                                    "decoded exact_objects {} exceeds MAX_OUTPUT_INSTANCES ({MAX_OUTPUT_INSTANCES})",
                                    exact_objects.len()
                                ),
                                false,
                            ));
                        }
                        add_payload_bytes(
                            &mut payload_bytes,
                            fragment_ref.len(),
                            corr,
                            FamilyFieldV1::Fragment,
                        )?;
                        for exact in exact_objects {
                            add_payload_bytes(
                                &mut payload_bytes,
                                exact.token.len(),
                                corr,
                                FamilyFieldV1::ExactObjects,
                            )?;
                        }
                    }
                    FamilyServiceResultV1::NamedRefusal { error } => {
                        validate_nested_error(error, &mut payload_bytes, corr)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn format_bounded_diagnostic(prefix: &str, detail: &str, suffix: &str) -> String {
        let max_detail =
            MAX_TEXT_FIELD_BYTES.saturating_sub(prefix.len().saturating_add(suffix.len()));
        let mut end = detail.len().min(max_detail);
        while end > 0 && !detail.is_char_boundary(end) {
            end -= 1;
        }
        let slice = detail.get(..end).unwrap_or("");
        format!("{prefix}{slice}{suffix}")
    }

    fn to_u32_count(
        len: usize,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<u32, ErrorV1> {
        u32::try_from(len).map_err(|_| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                "record count exceeds u32 range",
                false,
            )
        })
    }
}
