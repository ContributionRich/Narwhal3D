//! `Sweep1` / `Sweep2` offline V1 session (#720): native rail-to-section session
//! separation, selection-clear ordering, and supported section-count admission.
//!
//! # Public source authority (READ, MEASURED)
//!
//! - `narwhal3d/solid_commands.py` (`_SweepCmd`, `Sweep1Cmd`, `Sweep2Cmd`):
//!   - `preselect_names = 0` — rails and sections must be told apart; never guess
//!     from a preselected set.
//!   - `Sweep1` collects one rail (`"Select rail:"`) then cross-section curves
//!     (`"Select cross-section curves. Press Enter when done:"`), clearing the
//!     selection after rail collection (`_clear_selection`) before collecting
//!     cross-sections.
//!   - `Sweep2` collects two distinct rails (`"Select first rail:"`,
//!     `"Select second rail:"`) then cross-section curves, clearing the selection
//!     after each rail step.
//!   - `Sweep1` admits one section (`Freeform` or `Roadlike`, optional
//!     `RefitRail`) or 2..=4 whole-curve sections in `Freeform` with
//!     `RefitRail` disabled; `Roadlike` with 2..=4 sections, `RefitRail` with
//!     2..=4 sections, 5+ sections, and 0 sections are refused by name.
//!   - `Sweep2` admits one section (`MaintainHeight`, optional `RefitRails`);
//!     0 or 2+ sections are refused by name.
//!   - Unbuilt options (`ChainEdges`, `Point`, `ClosedSweep`, `ShapeBlending`,
//!     `UntrimmedMiters`) are refused non-terminally by name without modifying
//!     active command options.
//! - `native/pure_core/src/sweep_options.rs` (`SweepOptionRequest`,
//!   `validate_sweep_options`): option validation reused directly.
//! - `native/command_core/src/protocol.rs` (`Descriptor`, `Descriptor::validate`):
//!   reused to validate the `Sweep1` / `Sweep2` command descriptors.
//!
//! # Activation boundary
//!
//! This is an **offline Rust library contract** in
//! `other_commands::sweep_sessions::v1`. It is not a runtime ABI, C export,
//! production `CommandId`, geometry store, or effect acknowledgement. No outcome
//! claims a document effect was applied; production activation and Python
//! retirement remain deferred.
//!
//! # OURS compatibility choices
//!
//! - The versioned V1 envelope shapes (`InputV1`, `EventV1`, `ServiceRequestV1`,
//!   `ServiceReplyV1`, `StepV1`, `PlanV1`, `ErrorV1`), consecutive request
//!   watermarks, single outstanding `ServiceCorrelationV1` matching, and
//!   resource limits (`MAX_RECORDS = 65_536`, `MAX_OUTPUT_INSTANCES = 65_536`,
//!   `MAX_TEXT_BYTES = 16_384`, `MAX_PAYLOAD_BYTES = 33_554_432`) are project V1
//!   contracts, not reference-CAD limits.
//! - Rails and cross-sections carry explicit [`OperandRoleV1`] tags and are
//!   checked against both role tags and previously accepted rail identities so a
//!   retained rail cannot leak into sections even if a caller skips
//!   [`ActionV1::ClearSelection`].
//! - Structural/version/correlation/bounds rejections return `Err(ErrorV1)`
//!   without advancing state or the accepted-request watermark.

pub mod v1 {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt;

    use narwhal_pure_core::sweep_options::{
        validate_sweep_options, SweepOptionError, SweepOptionPlan, SweepOptionRequest,
        MAX_REFIT_TOLERANCE,
    };

    use crate::protocol::{Descriptor, OptionKind, OptionSpec, StepKind, Value};

    /// Only supported V1 schema version across all envelopes.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/component/result/action lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned output instances in one plan.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum UTF-8 bytes in any single text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate bytes across text/blob/token payloads in one envelope.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    /// Three-dimensional point or tangent vector in model coordinates.
    pub type Point3 = [f64; 3];
    /// Fixed 16-byte object identifier (must be non-nil).
    pub type ObjectIdV1 = [u8; 16];
    /// Fixed 16-byte group identifier in its distinct typed domain.
    pub type GroupIdV1 = [u8; 16];
    /// Fixed 16-byte layer identifier in its distinct typed domain.
    pub type LayerIdV1 = [u8; 16];

    /// Sub-object component kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Stable component reference preserving owner identity, kind, occurrence, and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Immutable operand reference preserving source object ID and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Captured construction-plane frame facts (validated by frame services;
    /// this module enforces finiteness and non-degenerate axes).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    impl CPlaneFrameV1 {
        /// World XY construction plane.
        pub const WORLD_TOP: Self = Self {
            origin: [0.0; 3],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };

        /// Returns `true` when all coordinates are finite.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }
    }

    /// Session-local correlation header carried by inputs, events, steps, and plans.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Geometry kind denoted by an [`ExactRefV1`] token.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum GeometryKindV1 {
        Surface,
        Polysurface,
        Solid,
        Curve,
    }

    /// Authority backing an [`ExactRefV1`] token.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ExactAuthorityV1 {
        OcctMasterWithRecipe,
        ExactNurbsWithRecipe,
        ExactPlanarWithRecipe,
    }

    /// Owned, bounded exact-geometry service reference plus typed facts.
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub struct ExactRefV1 {
        pub token: Vec<u8>,
        pub geometry_kind: GeometryKindV1,
        pub authority: ExactAuthorityV1,
        pub recipe_valid: bool,
    }

    /// Already-resolved curve point and tangent facts (no curve solver is assigned here).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CurveFrameFactsV1 {
        pub curve: OperandRefV1,
        pub point: Point3,
        pub tangent: Point3,
    }

    impl CurveFrameFactsV1 {
        /// Validates operand identity and finiteness of the resolved curve point and tangent.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            validate_operand(&self.curve, None)?;
            if !self
                .point
                .iter()
                .chain(self.tangent.iter())
                .all(|v| v.is_finite())
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    None,
                    FamilyFieldV1::Frame,
                    "Sweep: curve frame point and tangent must be finite",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Supported sweep command operation.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum SweepOperationV1 {
        Sweep1,
        Sweep2,
    }

    impl SweepOperationV1 {
        /// Canonical command name, MEASURED from `Sweep1Cmd` / `Sweep2Cmd`.
        pub const fn command_name(self) -> &'static str {
            match self {
                Self::Sweep1 => "Sweep1",
                Self::Sweep2 => "Sweep2",
            }
        }

        /// Required number of distinct rails for this operation.
        pub const fn expected_rail_count(self) -> usize {
            match self {
                Self::Sweep1 => 1,
                Self::Sweep2 => 2,
            }
        }

        /// Builds the `protocol::Descriptor` for this operation so step labels,
        /// `preselect_names = 0`, and declared options match `solid_commands.py`.
        pub fn descriptor(self) -> Descriptor {
            match self {
                Self::Sweep1 => Descriptor {
                    name: "Sweep1".to_owned(),
                    steps: vec![
                        ("Select rail:".to_owned(), StepKind::Objects),
                        (
                            "Select cross-section curves. Press Enter when done:".to_owned(),
                            StepKind::ObjectsMulti,
                        ),
                    ],
                    variable_points: false,
                    options: vec![
                        OptionSpec {
                            name: "Freeform".to_owned(),
                            kind: OptionKind::Mode,
                            default: None,
                        },
                        OptionSpec {
                            name: "Roadlike".to_owned(),
                            kind: OptionKind::Mode,
                            default: None,
                        },
                        OptionSpec {
                            name: "RefitRail".to_owned(),
                            kind: OptionKind::Toggle,
                            default: Some(Value::Bool(false)),
                        },
                        OptionSpec {
                            name: "ChainEdges".to_owned(),
                            kind: OptionKind::Mode,
                            default: None,
                        },
                        OptionSpec {
                            name: "Point".to_owned(),
                            kind: OptionKind::Mode,
                            default: None,
                        },
                        OptionSpec {
                            name: "ClosedSweep".to_owned(),
                            kind: OptionKind::Mode,
                            default: None,
                        },
                        OptionSpec {
                            name: "ShapeBlending".to_owned(),
                            kind: OptionKind::Mode,
                            default: None,
                        },
                        OptionSpec {
                            name: "UntrimmedMiters".to_owned(),
                            kind: OptionKind::Mode,
                            default: None,
                        },
                    ],
                    preselect_names: 0,
                    cancel_on_empty_set: false,
                    silent_empty_cancel: false,
                    mode_switches: Vec::new(),
                    step_options: Vec::new(),
                },
                Self::Sweep2 => Descriptor {
                    name: "Sweep2".to_owned(),
                    steps: vec![
                        ("Select first rail:".to_owned(), StepKind::Objects),
                        ("Select second rail:".to_owned(), StepKind::Objects),
                        (
                            "Select cross-section curves. Press Enter when done:".to_owned(),
                            StepKind::ObjectsMulti,
                        ),
                    ],
                    variable_points: false,
                    options: vec![
                        OptionSpec {
                            name: "MaintainHeight".to_owned(),
                            kind: OptionKind::Toggle,
                            default: Some(Value::Bool(false)),
                        },
                        OptionSpec {
                            name: "RefitRails".to_owned(),
                            kind: OptionKind::Toggle,
                            default: Some(Value::Bool(false)),
                        },
                        OptionSpec {
                            name: "ChainEdges".to_owned(),
                            kind: OptionKind::Mode,
                            default: None,
                        },
                        OptionSpec {
                            name: "Point".to_owned(),
                            kind: OptionKind::Mode,
                            default: None,
                        },
                        OptionSpec {
                            name: "ClosedSweep".to_owned(),
                            kind: OptionKind::Mode,
                            default: None,
                        },
                    ],
                    preselect_names: 0,
                    cancel_on_empty_set: false,
                    silent_empty_cancel: false,
                    mode_switches: Vec::new(),
                    step_options: Vec::new(),
                },
            }
        }
    }

    /// Explicit role bound to an operand fact so rails and sections remain separated.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum OperandRoleV1 {
        Rail,
        Section,
    }

    /// Immutable, role-bound resolved curve operand record.
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub struct SweepOperandFactV1 {
        pub operand: OperandRefV1,
        pub geometry_ref: ExactRefV1,
        pub role: OperandRoleV1,
        pub is_curve: bool,
    }

    /// `Sweep1` station frame style.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum SweepStyleV1 {
        Freeform,
        Roadlike,
    }

    impl SweepStyleV1 {
        /// Canonical style label, MEASURED from `Sweep1Cmd`.
        pub const fn name(self) -> &'static str {
            match self {
                Self::Freeform => "Freeform",
                Self::Roadlike => "Roadlike",
            }
        }
    }

    /// Declared unbuilt sweep options that refuse by name without mutating state.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum UnsupportedSweepOptionV1 {
        ChainEdges,
        Point,
        ClosedSweep,
        ShapeBlending,
        UntrimmedMiters,
    }

    impl UnsupportedSweepOptionV1 {
        /// Canonical option name, MEASURED from `Sweep1Cmd` / `Sweep2Cmd`.
        pub const fn name(self) -> &'static str {
            match self {
                Self::ChainEdges => "ChainEdges",
                Self::Point => "Point",
                Self::ClosedSweep => "ClosedSweep",
                Self::ShapeBlending => "ShapeBlending",
                Self::UntrimmedMiters => "UntrimmedMiters",
            }
        }
    }

    /// Raw V1 sweep options mapped onto `pure_core::sweep_options::SweepOptionRequest`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct SweepOptionsV1 {
        pub rail_count: u32,
        pub section_count: u32,
        pub closed_sweep: bool,
        pub has_start_point: bool,
        pub has_end_point: bool,
        pub maintain_height: bool,
        pub refit_tolerance: f64,
    }

    impl SweepOptionsV1 {
        /// Default valid options for the given operation.
        pub const fn default_for(operation: SweepOperationV1) -> Self {
            Self {
                rail_count: operation.expected_rail_count() as u32,
                section_count: 1,
                closed_sweep: false,
                has_start_point: false,
                has_end_point: false,
                maintain_height: false,
                refit_tolerance: 0.0,
            }
        }
    }

    /// Normalized option plan produced from `validate_sweep_options`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct SweepOptionPlanV1 {
        pub rail_count: u32,
        pub maintain_height: bool,
        pub refit_enabled: bool,
        pub refit_tolerance: f64,
    }

    impl From<SweepOptionPlan> for SweepOptionPlanV1 {
        fn from(plan: SweepOptionPlan) -> Self {
            Self {
                rail_count: plan.rail_count,
                maintain_height: plan.maintain_height != 0,
                refit_enabled: plan.refit_enabled != 0,
                refit_tolerance: plan.refit_tolerance,
            }
        }
    }

    /// Family-typed option change event.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum SweepOptionChangeV1 {
        Style(SweepStyleV1),
        MaintainHeight(bool),
        RefitTolerance(f64),
        Unsupported(UnsupportedSweepOptionV1),
    }

    /// Family-specific initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: SweepOperationV1,
        pub cplane: CPlaneFrameV1,
        pub options: SweepOptionsV1,
        pub rails: Vec<SweepOperandFactV1>,
        pub sections: Vec<SweepOperandFactV1>,
    }

    /// Complete initial snapshot validated before constructing a [`Session`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Parsed non-service input variants.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        RailSelection(Vec<SweepOperandFactV1>),
        SectionSelection(Vec<SweepOperandFactV1>),
        SupportedOptionChange(SweepOptionChangeV1),
        ConfirmPhase,
    }

    /// Discriminated V1 event payload.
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

    /// Typed service kind for the sweep session family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum FamilyServiceKindV1 {
        ValidateSweepAndBuild,
    }

    /// Correlation envelope binding one outstanding service request to its reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Family service request payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        ValidateSweepAndBuild {
            rails: Vec<SweepOperandFactV1>,
            sections: Vec<SweepOperandFactV1>,
            style: SweepStyleV1,
            options: SweepOptionsV1,
        },
    }

    /// Versioned service request emitted by [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    impl ServiceRequestV1 {
        /// Validates schema version, correlation identity, resource bounds, and payload invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "Sweep: service request schema_version {} is not supported (expected 1)",
                        self.schema_version
                    ),
                    false,
                ));
            }
            validate_service_correlation_identity(&self.correlation)?;
            let FamilyServiceRequestV1::ValidateSweepAndBuild {
                rails,
                sections,
                style,
                options,
            } = &self.request;
            let op = match rails.len() {
                1 => SweepOperationV1::Sweep1,
                2 => SweepOperationV1::Sweep2,
                _ => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::WrongRailCount,
                        None,
                        FamilyFieldV1::Rails,
                        format!("Sweep: expected 1 or 2 rails (got {})", rails.len()),
                        false,
                    ));
                }
            };
            check_record_total(
                record_count_facts(rails)
                    .and_then(|r| record_count_facts(sections).and_then(|s| r.checked_add(s))),
                None,
            )?;
            // Reserve at least 1 byte for the required non-empty output surface token.
            check_payload_total(
                payload_of_facts(rails).and_then(|r| {
                    payload_of_facts(sections).and_then(|s| r.checked_add(s)?.checked_add(1))
                }),
                None,
            )?;
            validate_sweep_role_lists(
                op,
                rails,
                sections,
                Some(self.correlation.base_revision),
                None,
            )?;
            let option_plan = validate_sweep_options_v1(op, options, sections.len(), None)?;
            if usize::try_from(options.section_count).ok() != Some(sections.len()) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedSectionCount,
                    None,
                    FamilyFieldV1::Sections,
                    "Sweep: options.section_count must match sections.len()",
                    false,
                ));
            }
            validate_sweep_mode_invariants(
                op,
                *style,
                rails,
                sections,
                option_plan.refit_enabled != 0,
                None,
            )?;
            Ok(())
        }
    }

    /// Typed service refusal wrapper.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Family service reply result variants.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        SweepBuilt {
            surface: ExactRefV1,
            option_plan: SweepOptionPlanV1,
        },
        NamedRefusal(NamedRefusal),
    }

    /// Versioned service reply fed into [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    impl ServiceReplyV1 {
        /// Validates schema version, service correlation identity, bounds, and result payload.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "Sweep: service reply schema_version {} is not supported (expected 1)",
                        self.schema_version
                    ),
                    false,
                ));
            }
            validate_service_correlation_identity(&self.correlation)?;
            match &self.result {
                FamilyServiceResultV1::SweepBuilt {
                    surface,
                    option_plan,
                } => {
                    check_payload_total(Some(surface.token.len()), None)?;
                    validate_exact_surface(surface, None, ErrorCodeV1::ReplyMismatch)?;
                    validate_option_plan(option_plan, None, ErrorCodeV1::ReplyMismatch)?;
                }
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    validate_named_refusal(&refusal.error, Some(&self.correlation), None)?;
                }
            }
            Ok(())
        }
    }

    /// Prompt stages for `Sweep1` and `Sweep2`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum FamilyPromptV1 {
        SelectRail,
        SelectFirstRail,
        SelectSecondRail,
        SelectSections,
    }

    impl FamilyPromptV1 {
        /// Exact prompt wording, MEASURED from `Sweep1Cmd.steps` / `Sweep2Cmd.steps`.
        pub const fn text(self) -> &'static str {
            match self {
                Self::SelectRail => "Select rail:",
                Self::SelectFirstRail => "Select first rail:",
                Self::SelectSecondRail => "Select second rail:",
                Self::SelectSections => "Select cross-section curves. Press Enter when done:",
            }
        }
    }

    /// Declared source-compatible session actions.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ActionV1 {
        ClearSelection,
    }

    /// No-change completion reasons (Sweep cancels on Escape or refuses invalid
    /// confirms rather than finishing NoChange; the variant stays part of V1).
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum FamilyNoChangeV1 {}

    /// Document history intent emitted on a validated plan.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Family-specific immutable sweep plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        Sweep {
            rails: Vec<SweepOperandFactV1>,
            sections: Vec<SweepOperandFactV1>,
            style: SweepStyleV1,
            option_plan: SweepOptionPlanV1,
            surface: ExactRefV1,
        },
    }

    /// Immutable versioned sweep execution intent.
    #[derive(Clone, Debug, PartialEq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<[u8; 16]>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    impl PlanV1 {
        /// Validates schema version, identity, bounds, non-consumption, role separation,
        /// option plan, and exact surface invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let correlation = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    correlation,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "Sweep: plan schema_version {} is not supported (expected 1)",
                        self.schema_version
                    ),
                    false,
                ));
            }
            validate_correlation_identity(&self.correlation)?;
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::HistoryIntent,
                    "Sweep: plan must use ExistingSingleRecordOnApply",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::ConsumeIds,
                    "Sweep: input rails and sections are retained (consume_ids must be [])",
                    false,
                ));
            }
            let FamilyPlanV1::Sweep {
                rails,
                sections,
                style,
                option_plan,
                surface,
            } = &self.family;
            check_record_total(
                record_count_operands(&self.expected_operands).and_then(|ops| {
                    record_count_facts(rails).and_then(|r| {
                        record_count_facts(sections)
                            .and_then(|s| ops.checked_add(r)?.checked_add(s))
                    })
                }),
                correlation,
            )?;
            check_payload_total(
                payload_of_facts(rails).and_then(|r| {
                    payload_of_facts(sections)
                        .and_then(|s| r.checked_add(s)?.checked_add(surface.token.len()))
                }),
                correlation,
            )?;
            check_planned_outputs(1, correlation)?;
            let op = match rails.len() {
                1 => SweepOperationV1::Sweep1,
                2 => SweepOperationV1::Sweep2,
                _ => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::WrongRailCount,
                        correlation,
                        FamilyFieldV1::Rails,
                        format!("Sweep: plan must have 1 or 2 rails (got {})", rails.len()),
                        false,
                    ));
                }
            };
            validate_sweep_role_lists(
                op,
                rails,
                sections,
                Some(self.correlation.document_revision),
                correlation,
            )?;
            validate_option_plan(option_plan, correlation, ErrorCodeV1::InvalidIdentity)?;
            if option_plan.rail_count as usize != rails.len() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::WrongRailCount,
                    correlation,
                    FamilyFieldV1::Option,
                    "Sweep: option_plan.rail_count does not match rail count",
                    false,
                ));
            }
            if rails.len() == 1 && option_plan.maintain_height {
                return Err(ErrorV1::new(
                    ErrorCodeV1::SweepOptionRefused,
                    correlation,
                    FamilyFieldV1::Option,
                    "MaintainHeight is only supported for Sweep2",
                    false,
                ));
            }
            validate_sweep_mode_invariants(
                op,
                *style,
                rails,
                sections,
                option_plan.refit_enabled,
                correlation,
            )?;
            if self.expected_operands.len() != rails.len() + sections.len()
                || self
                    .expected_operands
                    .iter()
                    .zip(rails.iter().chain(sections.iter()))
                    .any(|(expected, fact)| *expected != fact.operand)
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::ExpectedOperands,
                    "Sweep: expected_operands must match ordered rails followed by sections",
                    false,
                ));
            }
            validate_exact_surface(surface, correlation, ErrorCodeV1::InvalidIdentity)?;
            Ok(())
        }
    }

    /// Typed outcome of one accepted transition.
    #[derive(Clone, Debug, PartialEq)]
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

    impl StepV1 {
        /// Validates step envelope version, correlation, and nested outcome records.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let correlation = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    correlation,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "Sweep: step schema_version {} is not supported (expected 1)",
                        self.schema_version
                    ),
                    false,
                ));
            }
            validate_correlation_identity(&self.correlation)?;
            match &self.outcome {
                StepOutcomeV1::AwaitInput {
                    diagnostic,
                    actions,
                    ..
                } => {
                    check_record_total(Some(actions.len()), correlation)?;
                    if let Some(err) = diagnostic {
                        err.validate()?;
                        check_error_correlation_matches(err, &self.correlation)?;
                    }
                    Ok(())
                }
                StepOutcomeV1::AwaitService { request } => {
                    request.validate()?;
                    if request.correlation.session_id != self.correlation.session_id
                        || request.correlation.document_id != self.correlation.document_id
                        || request.correlation.base_revision != self.correlation.document_revision
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            correlation,
                            FamilyFieldV1::ServiceCorrelation,
                            "Sweep: service request correlation does not match step correlation",
                            false,
                        ));
                    }
                    Ok(())
                }
                StepOutcomeV1::Ready { plan } => {
                    if plan.correlation != self.correlation {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            correlation,
                            FamilyFieldV1::Correlation,
                            "Sweep: plan correlation does not match step correlation",
                            false,
                        ));
                    }
                    plan.validate()
                }
                StepOutcomeV1::Refused { error, .. } => {
                    error.validate()?;
                    check_error_correlation_matches(error, &self.correlation)
                }
                StepOutcomeV1::NoChange { .. } | StepOutcomeV1::Cancelled => Ok(()),
            }
        }
    }

    /// Common V1 error codes plus the Sweep family error codes.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
        WrongRailCount,
        RailSectionRoleLeak,
        UnsupportedSectionCount,
        SweepOptionRefused,
    }

    /// Typed field identifier for diagnostics and refusals.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        SessionId,
        RequestId,
        DocumentId,
        DocumentRevision,
        Operands,
        Operand,
        Component,
        Rails,
        Sections,
        GeometryRef,
        Surface,
        Frame,
        CPlane,
        Option,
        Text,
        Token,
        ServiceCorrelation,
        NamedRefusal,
        ExpectedOperands,
        ConsumeIds,
        HistoryIntent,
        Actions,
    }

    /// Structured, versioned error/diagnostic record.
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
        /// Construct a V1 error record.
        pub fn new(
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

        /// Validate error envelope schema version, text bound, and optional correlation.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "Sweep: error schema_version {} is not supported (expected 1)",
                        self.schema_version
                    ),
                    false,
                ));
            }
            check_text_len(self.diagnostic.len(), self.correlation, FamilyFieldV1::Text)?;
            if let Some(corr) = &self.correlation {
                validate_correlation_identity(corr)?;
            }
            Ok(())
        }
    }

    impl fmt::Display for ErrorV1 {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{}", self.diagnostic)
        }
    }

    impl std::error::Error for ErrorV1 {}

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        SelectRail,
        SelectFirstRail,
        SelectSecondRail,
        SelectSections,
        AwaitService,
        Closed,
    }

    impl StageV1 {
        fn prompt(self) -> Option<FamilyPromptV1> {
            match self {
                Self::SelectRail => Some(FamilyPromptV1::SelectRail),
                Self::SelectFirstRail => Some(FamilyPromptV1::SelectFirstRail),
                Self::SelectSecondRail => Some(FamilyPromptV1::SelectSecondRail),
                Self::SelectSections => Some(FamilyPromptV1::SelectSections),
                Self::AwaitService | Self::Closed => None,
            }
        }
    }

    /// Callable offline `Sweep1` / `Sweep2` command session.
    ///
    /// Enforces distinct rail-vs-section phases, explicit [`ActionV1::ClearSelection`]
    /// on rail transitions, role-bound operand separation, `sweep_options` validation,
    /// supported section-count admission, and strict V1 correlation/service bounds.
    #[derive(Clone, Debug)]
    pub struct Session {
        correlation: CorrelationV1,
        next_request_id: u64,
        next_service_id: u64,
        operation: SweepOperationV1,
        cplane: CPlaneFrameV1,
        style: SweepStyleV1,
        options: SweepOptionsV1,
        rails: Vec<SweepOperandFactV1>,
        sections: Vec<SweepOperandFactV1>,
        snapshot_revisions: BTreeMap<ObjectIdV1, u64>,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
    }

    impl Session {
        /// Validates the complete initial snapshot before constructing a session.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let corr_opt = Some(input.correlation);
            if input.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    corr_opt,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "Sweep: input schema_version {} is not supported (expected 1)",
                        input.schema_version
                    ),
                    false,
                ));
            }
            validate_correlation_identity(&input.correlation)?;
            if input.correlation.request_id != 1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr_opt,
                    FamilyFieldV1::RequestId,
                    format!(
                        "Sweep: begin must use request_id 1 (got {})",
                        input.correlation.request_id
                    ),
                    false,
                ));
            }
            let total_records = record_count_operands(&input.operands).and_then(|ops| {
                record_count_facts(&input.family.rails).and_then(|r| {
                    record_count_facts(&input.family.sections)
                        .and_then(|s| ops.checked_add(r)?.checked_add(s))
                })
            });
            check_record_total(total_records, corr_opt)?;
            let total_payload = payload_of_facts(&input.family.rails).and_then(|r| {
                payload_of_facts(&input.family.sections).and_then(|s| r.checked_add(s))
            });
            check_payload_total(total_payload, corr_opt)?;

            validate_frame(&input.family.cplane, corr_opt, FamilyFieldV1::CPlane)?;
            if let Some(frame) = &input.frame {
                validate_frame(frame, corr_opt, FamilyFieldV1::Frame)?;
                if *frame != input.family.cplane {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr_opt,
                        FamilyFieldV1::Frame,
                        "Sweep: InputV1.frame must match FamilyInputV1.cplane when supplied",
                        false,
                    ));
                }
            }

            let mut snapshot_revisions = BTreeMap::new();
            for op in &input.operands {
                validate_operand(op, corr_opt)?;
                check_operand_not_future(op, input.correlation.document_revision, corr_opt)?;
                record_snapshot_revision(
                    &mut snapshot_revisions,
                    op.object_id,
                    op.revision,
                    corr_opt,
                )?;
            }

            let op = input.family.operation;
            let expected_rails = op.expected_rail_count();
            if input.family.options.rail_count as usize != expected_rails {
                return Err(ErrorV1::new(
                    ErrorCodeV1::WrongRailCount,
                    corr_opt,
                    FamilyFieldV1::Option,
                    format!(
                        "{}: options.rail_count must be {} (got {})",
                        op.command_name(),
                        expected_rails,
                        input.family.options.rail_count
                    ),
                    false,
                ));
            }
            if !input.family.options.refit_tolerance.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    corr_opt,
                    FamilyFieldV1::Option,
                    "Sweep: refit_tolerance must be finite",
                    false,
                ));
            }
            let _ = validate_sweep_options_v1(
                op,
                &input.family.options,
                input.family.sections.len().max(1),
                corr_opt,
            )?;

            if input.family.rails.len() > expected_rails {
                return Err(ErrorV1::new(
                    ErrorCodeV1::WrongRailCount,
                    corr_opt,
                    FamilyFieldV1::Rails,
                    format!(
                        "{}: expected at most {} rail(s) at begin (got {})",
                        op.command_name(),
                        expected_rails,
                        input.family.rails.len()
                    ),
                    false,
                ));
            }
            if !input.family.sections.is_empty() && input.family.rails.len() < expected_rails {
                return Err(ErrorV1::new(
                    ErrorCodeV1::RailSectionRoleLeak,
                    corr_opt,
                    FamilyFieldV1::Sections,
                    format!(
                        "{}: sections cannot be supplied before {} rail(s) are established",
                        op.command_name(),
                        expected_rails
                    ),
                    false,
                ));
            }

            for (idx, rail) in input.family.rails.iter().enumerate() {
                if rail.role != OperandRoleV1::Rail {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::RailSectionRoleLeak,
                        corr_opt,
                        FamilyFieldV1::Rails,
                        "Sweep: initial rail record must carry OperandRoleV1::Rail",
                        false,
                    ));
                }
                validate_curve_fact(rail, corr_opt, FamilyFieldV1::Rails)?;
                check_operand_not_future(
                    &rail.operand,
                    input.correlation.document_revision,
                    corr_opt,
                )?;
                record_snapshot_revision(
                    &mut snapshot_revisions,
                    rail.operand.object_id,
                    rail.operand.revision,
                    corr_opt,
                )?;
                if input
                    .family
                    .rails
                    .get(..idx)
                    .is_some_and(|prior| prior.iter().any(|r| fact_key(r) == fact_key(rail)))
                {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr_opt,
                        FamilyFieldV1::Rails,
                        "Sweep: duplicate rail occurrence in initial snapshot",
                        false,
                    ));
                }
            }
            for (idx, section) in input.family.sections.iter().enumerate() {
                if section.role != OperandRoleV1::Section {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::RailSectionRoleLeak,
                        corr_opt,
                        FamilyFieldV1::Sections,
                        "Sweep: initial section record must carry OperandRoleV1::Section",
                        false,
                    ));
                }
                validate_curve_fact(section, corr_opt, FamilyFieldV1::Sections)?;
                check_operand_not_future(
                    &section.operand,
                    input.correlation.document_revision,
                    corr_opt,
                )?;
                record_snapshot_revision(
                    &mut snapshot_revisions,
                    section.operand.object_id,
                    section.operand.revision,
                    corr_opt,
                )?;
                if input
                    .family
                    .rails
                    .iter()
                    .any(|r| fact_key(r) == fact_key(section))
                {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::RailSectionRoleLeak,
                        corr_opt,
                        FamilyFieldV1::Sections,
                        "Sweep: rail curve cannot also appear as a cross-section",
                        false,
                    ));
                }
                if input
                    .family
                    .sections
                    .get(..idx)
                    .is_some_and(|prior| prior.iter().any(|s| fact_key(s) == fact_key(section)))
                {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr_opt,
                        FamilyFieldV1::Sections,
                        "Sweep: duplicate section occurrence in initial snapshot",
                        false,
                    ));
                }
            }

            let stage = match (op, input.family.rails.len()) {
                (SweepOperationV1::Sweep1, 0) => StageV1::SelectRail,
                (SweepOperationV1::Sweep2, 0) => StageV1::SelectFirstRail,
                (SweepOperationV1::Sweep2, 1) => StageV1::SelectSecondRail,
                (_, _) => StageV1::SelectSections,
            };
            let actions = if input.family.rails.is_empty() {
                Vec::new()
            } else {
                vec![ActionV1::ClearSelection]
            };
            let prompt = stage.prompt().unwrap_or(FamilyPromptV1::SelectSections);
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation: input.correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt,
                    diagnostic: None,
                    actions,
                },
            };
            let mut normalized_options = input.family.options;
            if normalized_options.refit_tolerance == 0.0 {
                normalized_options.refit_tolerance = 0.0;
            }
            normalized_options.section_count =
                u32::try_from(input.family.sections.len()).map_err(|_| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr_opt,
                        FamilyFieldV1::Sections,
                        "Sweep: initial section count overflows u32",
                        false,
                    )
                })?;
            Ok((
                Self {
                    correlation: input.correlation,
                    next_request_id: 2,
                    next_service_id: 1,
                    operation: op,
                    cplane: input.family.cplane,
                    style: SweepStyleV1::Freeform,
                    options: normalized_options,
                    rails: input.family.rails,
                    sections: input.family.sections,
                    snapshot_revisions,
                    stage,
                    pending: None,
                },
                step,
            ))
        }

        /// Session-pinned correlation identity (request 1).
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Next consecutive `request_id` this session will accept.
        pub fn next_request_id(&self) -> u64 {
            self.next_request_id
        }

        /// Operation this session drives (`Sweep1` or `Sweep2`).
        pub fn operation(&self) -> SweepOperationV1 {
            self.operation
        }

        /// Captured construction plane pinned by this session.
        pub fn cplane(&self) -> CPlaneFrameV1 {
            self.cplane
        }

        /// Active frame style (`Freeform` or `Roadlike`).
        pub fn style(&self) -> SweepStyleV1 {
            self.style
        }

        /// Current validated options snapshot.
        pub fn options(&self) -> SweepOptionsV1 {
            self.options
        }

        /// Accepted rails in selection order.
        pub fn rails(&self) -> &[SweepOperandFactV1] {
            &self.rails
        }

        /// Accepted cross-sections in selection order.
        pub fn sections(&self) -> &[SweepOperandFactV1] {
            &self.sections
        }

        /// Outstanding service request when awaiting a backend reply.
        pub fn pending_request(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// Current prompt if the session is awaiting user input.
        pub fn current_prompt(&self) -> Option<FamilyPromptV1> {
            self.stage.prompt()
        }

        /// Returns `true` once the session has reached a terminal state.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// Advances the session by one versioned event.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr_opt = Some(event.correlation);
            if self.is_closed() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    corr_opt,
                    FamilyFieldV1::Correlation,
                    format!(
                        "{}: session is already complete",
                        self.operation.command_name()
                    ),
                    false,
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    corr_opt,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "{}: event schema_version {} is not supported (expected 1)",
                        self.operation.command_name(),
                        event.schema_version
                    ),
                    false,
                ));
            }
            self.check_event_bounds(&event)?;
            self.check_event_correlation(&event.correlation)?;
            match event.value {
                EventValueV1::ServiceReply(reply) => {
                    self.handle_service_reply(event.correlation, reply)
                }
                EventValueV1::Parsed(parsed) => self.handle_parsed(event.correlation, parsed),
            }
        }

        fn check_event_bounds(&self, event: &EventV1) -> Result<(), ErrorV1> {
            let corr_opt = Some(event.correlation);
            match &event.value {
                EventValueV1::Parsed(parsed) => match parsed {
                    ParsedInputV1::Point(point) => {
                        if !point.iter().all(|v| v.is_finite()) {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                corr_opt,
                                FamilyFieldV1::Frame,
                                "Sweep: point input contains a non-finite coordinate",
                                false,
                            ));
                        }
                    }
                    ParsedInputV1::Scalar(value) => {
                        if !value.is_finite() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                corr_opt,
                                FamilyFieldV1::Option,
                                "Sweep: scalar input is not finite",
                                false,
                            ));
                        }
                    }
                    ParsedInputV1::Text(text) => {
                        check_text_len(text.len(), corr_opt, FamilyFieldV1::Text)?;
                    }
                    ParsedInputV1::Select(operands) => {
                        let total = record_count_operands(operands)
                            .and_then(|n| self.held_record_count().and_then(|h| n.checked_add(h)));
                        check_record_total(total, corr_opt)?;
                        for op in operands {
                            validate_operand(op, corr_opt)?;
                        }
                    }
                    ParsedInputV1::RailSelection(facts)
                    | ParsedInputV1::SectionSelection(facts) => {
                        let total = record_count_facts(facts)
                            .and_then(|n| self.held_record_count().and_then(|h| n.checked_add(h)));
                        check_record_total(total, corr_opt)?;
                        let payload = payload_of_facts(facts)
                            .and_then(|n| self.held_payload_bytes().and_then(|h| n.checked_add(h)));
                        check_payload_total(payload, corr_opt)?;
                    }
                    ParsedInputV1::SupportedOptionChange(SweepOptionChangeV1::RefitTolerance(
                        tol,
                    )) => {
                        if !tol.is_finite() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                corr_opt,
                                FamilyFieldV1::Option,
                                "Sweep: refit_tolerance is not finite",
                                false,
                            ));
                        }
                    }
                    ParsedInputV1::Enter
                    | ParsedInputV1::Cancel
                    | ParsedInputV1::ConfirmPhase
                    | ParsedInputV1::SupportedOptionChange(_) => {}
                },
                EventValueV1::ServiceReply(reply) => {
                    if reply.schema_version != SCHEMA_VERSION {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedVersion,
                            corr_opt,
                            FamilyFieldV1::SchemaVersion,
                            format!(
                                "Sweep: service reply schema_version {} is not supported (expected 1)",
                                reply.schema_version
                            ),
                            false,
                        ));
                    }
                    match &reply.result {
                        FamilyServiceResultV1::SweepBuilt {
                            surface,
                            option_plan,
                        } => {
                            let payload = self
                                .held_payload_bytes()
                                .and_then(|h| h.checked_add(surface.token.len()));
                            check_payload_total(payload, corr_opt)?;
                            if !option_plan.refit_tolerance.is_finite() {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::NonFinite,
                                    corr_opt,
                                    FamilyFieldV1::Option,
                                    "Sweep: reply option_plan.refit_tolerance is not finite",
                                    false,
                                ));
                            }
                        }
                        FamilyServiceResultV1::NamedRefusal(refusal) => {
                            if refusal.error.schema_version != SCHEMA_VERSION {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::UnsupportedVersion,
                                    corr_opt,
                                    FamilyFieldV1::SchemaVersion,
                                    "Sweep: named refusal schema_version is not supported (expected 1)",
                                    false,
                                ));
                            }
                            check_text_len(
                                refusal.error.diagnostic.len(),
                                corr_opt,
                                FamilyFieldV1::NamedRefusal,
                            )?;
                        }
                    }
                }
            }
            Ok(())
        }

        fn held_record_count(&self) -> Option<usize> {
            record_count_facts(&self.rails)
                .and_then(|r| record_count_facts(&self.sections).and_then(|s| r.checked_add(s)))
        }

        fn held_payload_bytes(&self) -> Option<usize> {
            payload_of_facts(&self.rails)
                .and_then(|r| payload_of_facts(&self.sections).and_then(|s| r.checked_add(s)))
        }

        fn check_event_correlation(&self, correlation: &CorrelationV1) -> Result<(), ErrorV1> {
            let corr_opt = Some(*correlation);
            if correlation.session_id == 0 || correlation.session_id != self.correlation.session_id
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr_opt,
                    FamilyFieldV1::SessionId,
                    "Sweep: event session_id does not match this session",
                    false,
                ));
            }
            if correlation.document_id != self.correlation.document_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr_opt,
                    FamilyFieldV1::DocumentId,
                    "Sweep: event document_id does not match this session",
                    false,
                ));
            }
            if correlation.document_revision != self.correlation.document_revision {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    corr_opt,
                    FamilyFieldV1::DocumentRevision,
                    format!(
                        "Sweep: event document_revision {} is stale (expected {})",
                        correlation.document_revision, self.correlation.document_revision
                    ),
                    false,
                ));
            }
            if correlation.request_id == 0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr_opt,
                    FamilyFieldV1::RequestId,
                    "Sweep: request_id must be nonzero",
                    false,
                ));
            }
            if correlation.request_id < self.next_request_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::DuplicateRequest,
                    corr_opt,
                    FamilyFieldV1::RequestId,
                    format!(
                        "Sweep: request {} was already accepted (next is {})",
                        correlation.request_id, self.next_request_id
                    ),
                    false,
                ));
            }
            if correlation.request_id > self.next_request_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr_opt,
                    FamilyFieldV1::RequestId,
                    format!(
                        "Sweep: request {} is out of order (expected {})",
                        correlation.request_id, self.next_request_id
                    ),
                    false,
                ));
            }
            Ok(())
        }

        fn bump_request_watermark(&mut self, correlation: CorrelationV1) -> Result<(), ErrorV1> {
            self.next_request_id = self.next_request_id.checked_add(1).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::RequestId,
                    "Sweep: request counter exhausted",
                    false,
                )
            })?;
            Ok(())
        }

        fn await_current_step(
            &self,
            correlation: CorrelationV1,
            diagnostic: Option<ErrorV1>,
            actions: Vec<ActionV1>,
        ) -> StepV1 {
            StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: self
                        .stage
                        .prompt()
                        .unwrap_or(FamilyPromptV1::SelectSections),
                    diagnostic,
                    actions,
                },
            }
        }

        fn handle_parsed(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            if matches!(parsed, ParsedInputV1::Cancel) {
                self.bump_request_watermark(correlation)?;
                self.pending = None;
                self.stage = StageV1::Closed;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation,
                    outcome: StepOutcomeV1::Cancelled,
                });
            }
            if self.stage == StageV1::AwaitService {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(correlation),
                    FamilyFieldV1::ServiceCorrelation,
                    "Sweep: a service request is pending; only its matching reply or Cancel is accepted",
                    false,
                ));
            }
            match parsed {
                ParsedInputV1::RailSelection(facts) => {
                    self.handle_rail_selection(correlation, facts)
                }
                ParsedInputV1::SectionSelection(facts) => {
                    self.handle_section_selection(correlation, facts)
                }
                ParsedInputV1::SupportedOptionChange(change) => {
                    self.handle_option_change(correlation, change)
                }
                ParsedInputV1::ConfirmPhase | ParsedInputV1::Enter => {
                    self.handle_confirm(correlation)
                }
                ParsedInputV1::Select(_) => {
                    self.bump_request_watermark(correlation)?;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation,
                        outcome: StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::UnsupportedRoute,
                                Some(correlation),
                                FamilyFieldV1::Operands,
                                format!(
                                    "{}: bare operand selection without resolved role and exact curve facts is not supported",
                                    self.operation.command_name()
                                ),
                                true,
                            ),
                            terminal: false,
                        },
                    })
                }
                ParsedInputV1::Text(text) => self.handle_text(correlation, &text),
                ParsedInputV1::Point(_) => {
                    self.bump_request_watermark(correlation)?;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation,
                        outcome: StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::UnsupportedRoute,
                                Some(correlation),
                                FamilyFieldV1::Option,
                                format!(
                                    "{}: the Point option is not implemented yet",
                                    self.operation.command_name()
                                ),
                                true,
                            ),
                            terminal: false,
                        },
                    })
                }
                ParsedInputV1::Scalar(_) => {
                    self.bump_request_watermark(correlation)?;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation,
                        outcome: StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::UnsupportedRoute,
                                Some(correlation),
                                FamilyFieldV1::Option,
                                format!(
                                    "{}: bare scalar input is not supported at this prompt",
                                    self.operation.command_name()
                                ),
                                true,
                            ),
                            terminal: false,
                        },
                    })
                }
                ParsedInputV1::Cancel => unreachable!("handled above"),
            }
        }

        fn handle_rail_selection(
            &mut self,
            correlation: CorrelationV1,
            facts: Vec<SweepOperandFactV1>,
        ) -> Result<StepV1, ErrorV1> {
            if !matches!(
                self.stage,
                StageV1::SelectRail | StageV1::SelectFirstRail | StageV1::SelectSecondRail
            ) {
                self.bump_request_watermark(correlation)?;
                return Ok(self.await_current_step(
                    correlation,
                    Some(ErrorV1::new(
                        ErrorCodeV1::RailSectionRoleLeak,
                        Some(correlation),
                        FamilyFieldV1::Rails,
                        format!(
                            "{}: rails are already selected; select cross-section curves",
                            self.operation.command_name()
                        ),
                        true,
                    )),
                    Vec::new(),
                ));
            }
            if facts.is_empty() {
                self.bump_request_watermark(correlation)?;
                return Ok(self.await_current_step(
                    correlation,
                    Some(ErrorV1::new(
                        ErrorCodeV1::WrongRailCount,
                        Some(correlation),
                        FamilyFieldV1::Rails,
                        "Nothing selected",
                        true,
                    )),
                    Vec::new(),
                ));
            }
            let Some(rail) = (facts.len() == 1).then(|| facts.first()).flatten() else {
                self.bump_request_watermark(correlation)?;
                return Ok(self.await_current_step(
                    correlation,
                    Some(ErrorV1::new(
                        ErrorCodeV1::WrongRailCount,
                        Some(correlation),
                        FamilyFieldV1::Rails,
                        format!(
                            "{}: select one curve, segment or surface edge for this rail",
                            self.operation.command_name()
                        ),
                        true,
                    )),
                    Vec::new(),
                ));
            };
            if rail.role != OperandRoleV1::Rail {
                self.bump_request_watermark(correlation)?;
                return Ok(self.await_current_step(
                    correlation,
                    Some(ErrorV1::new(
                        ErrorCodeV1::RailSectionRoleLeak,
                        Some(correlation),
                        FamilyFieldV1::Rails,
                        format!(
                            "{}: section-roled operand cannot answer a rail prompt",
                            self.operation.command_name()
                        ),
                        true,
                    )),
                    Vec::new(),
                ));
            }
            // Stale revision against component or pinned document snapshot rejects before use.
            check_operand_not_future(
                &rail.operand,
                self.correlation.document_revision,
                Some(correlation),
            )?;
            check_fact_snapshot_revision(rail, &self.snapshot_revisions, Some(correlation))?;
            if let Err(diag) = validate_curve_fact(rail, Some(correlation), FamilyFieldV1::Rails) {
                self.bump_request_watermark(correlation)?;
                return Ok(self.await_current_step(correlation, Some(diag), Vec::new()));
            }
            if self
                .rails
                .iter()
                .any(|existing| fact_key(existing) == fact_key(rail))
            {
                self.bump_request_watermark(correlation)?;
                return Ok(self.await_current_step(
                    correlation,
                    Some(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        Some(correlation),
                        FamilyFieldV1::Rails,
                        format!(
                            "{}: second rail cannot duplicate the first rail occurrence",
                            self.operation.command_name()
                        ),
                        true,
                    )),
                    Vec::new(),
                ));
            }
            self.bump_request_watermark(correlation)?;
            self.snapshot_revisions
                .insert(rail.operand.object_id, rail.operand.revision);
            self.rails.push(rail.clone());
            self.stage = match (self.operation, self.rails.len()) {
                (SweepOperationV1::Sweep1, _) => StageV1::SelectSections,
                (SweepOperationV1::Sweep2, 1) => StageV1::SelectSecondRail,
                (SweepOperationV1::Sweep2, _) => StageV1::SelectSections,
            };
            // Explicit ClearSelection separates rail collection from subsequent phases.
            Ok(self.await_current_step(correlation, None, vec![ActionV1::ClearSelection]))
        }

        fn handle_section_selection(
            &mut self,
            correlation: CorrelationV1,
            facts: Vec<SweepOperandFactV1>,
        ) -> Result<StepV1, ErrorV1> {
            if self.stage != StageV1::SelectSections {
                self.bump_request_watermark(correlation)?;
                return Ok(self.await_current_step(
                    correlation,
                    Some(ErrorV1::new(
                        ErrorCodeV1::RailSectionRoleLeak,
                        Some(correlation),
                        FamilyFieldV1::Sections,
                        format!(
                            "{}: select rail curve(s) before selecting cross-sections",
                            self.operation.command_name()
                        ),
                        true,
                    )),
                    Vec::new(),
                ));
            }
            if facts.is_empty() {
                self.bump_request_watermark(correlation)?;
                return Ok(self.await_current_step(
                    correlation,
                    Some(ErrorV1::new(
                        ErrorCodeV1::UnsupportedSectionCount,
                        Some(correlation),
                        FamilyFieldV1::Sections,
                        "Nothing selected",
                        true,
                    )),
                    Vec::new(),
                ));
            }
            // Check snapshot revisions first so a stale operand never mutates watermark or state.
            for fact in &facts {
                check_operand_not_future(
                    &fact.operand,
                    self.correlation.document_revision,
                    Some(correlation),
                )?;
                check_fact_snapshot_revision(fact, &self.snapshot_revisions, Some(correlation))?;
            }
            let mut batch_revisions = self.snapshot_revisions.clone();
            for fact in &facts {
                record_snapshot_revision(
                    &mut batch_revisions,
                    fact.operand.object_id,
                    fact.operand.revision,
                    Some(correlation),
                )?;
            }
            // Validate role separation and exact curve facts across the whole batch atomically.
            let rail_keys: BTreeSet<_> = self.rails.iter().map(occurrence_identity).collect();
            let mut seen_sections: BTreeSet<_> =
                self.sections.iter().map(occurrence_identity).collect();
            for fact in &facts {
                let key = occurrence_identity(fact);
                if fact.role != OperandRoleV1::Section || rail_keys.contains(&key) {
                    self.bump_request_watermark(correlation)?;
                    return Ok(self.await_current_step(
                        correlation,
                        Some(ErrorV1::new(
                            ErrorCodeV1::RailSectionRoleLeak,
                            Some(correlation),
                            FamilyFieldV1::Sections,
                            format!(
                                "{}: rail curve cannot be selected as a cross-section",
                                self.operation.command_name()
                            ),
                            true,
                        )),
                        Vec::new(),
                    ));
                }
                if let Err(diag) =
                    validate_curve_fact(fact, Some(correlation), FamilyFieldV1::Sections)
                {
                    self.bump_request_watermark(correlation)?;
                    return Ok(self.await_current_step(correlation, Some(diag), Vec::new()));
                }
                if !seen_sections.insert(key) {
                    self.bump_request_watermark(correlation)?;
                    return Ok(self.await_current_step(
                        correlation,
                        Some(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            Some(correlation),
                            FamilyFieldV1::Sections,
                            format!(
                                "{}: duplicate cross-section occurrence",
                                self.operation.command_name()
                            ),
                            true,
                        )),
                        Vec::new(),
                    ));
                }
            }
            let total_sections = self
                .sections
                .len()
                .checked_add(facts.len())
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(correlation),
                        FamilyFieldV1::Sections,
                        "Sweep: section count overflows",
                        false,
                    )
                })?;
            let section_count = u32::try_from(total_sections).map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Sections,
                    "Sweep: section count overflows u32",
                    false,
                )
            })?;
            self.bump_request_watermark(correlation)?;
            self.snapshot_revisions = batch_revisions;
            self.sections.extend(facts);
            self.options.section_count = section_count;
            Ok(self.await_current_step(correlation, None, Vec::new()))
        }

        fn handle_option_change(
            &mut self,
            correlation: CorrelationV1,
            change: SweepOptionChangeV1,
        ) -> Result<StepV1, ErrorV1> {
            self.bump_request_watermark(correlation)?;
            match change {
                SweepOptionChangeV1::Unsupported(opt) => Ok(StepV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation,
                    outcome: StepOutcomeV1::Refused {
                        error: ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            Some(correlation),
                            FamilyFieldV1::Option,
                            format!(
                                "{}: the {} option is not implemented yet",
                                self.operation.command_name(),
                                opt.name()
                            ),
                            true,
                        ),
                        terminal: false,
                    },
                }),
                SweepOptionChangeV1::Style(style) => {
                    if self.operation != SweepOperationV1::Sweep1 {
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION,
                            correlation,
                            outcome: StepOutcomeV1::Refused {
                                error: ErrorV1::new(
                                    ErrorCodeV1::SweepOptionRefused,
                                    Some(correlation),
                                    FamilyFieldV1::Option,
                                    format!(
                                        "{}: the {} option is not implemented yet",
                                        self.operation.command_name(),
                                        style.name()
                                    ),
                                    true,
                                ),
                                terminal: false,
                            },
                        });
                    }
                    self.style = style;
                    Ok(self.await_current_step(correlation, None, Vec::new()))
                }
                SweepOptionChangeV1::MaintainHeight(maintain_height) => {
                    let mut candidate = self.options;
                    candidate.maintain_height = maintain_height;
                    match validate_sweep_options_v1(
                        self.operation,
                        &candidate,
                        self.sections.len().max(1),
                        Some(correlation),
                    ) {
                        Ok(_) => {
                            self.options = candidate;
                            Ok(self.await_current_step(correlation, None, Vec::new()))
                        }
                        Err(err) => Ok(StepV1 {
                            schema_version: SCHEMA_VERSION,
                            correlation,
                            outcome: StepOutcomeV1::Refused {
                                error: err,
                                terminal: false,
                            },
                        }),
                    }
                }
                SweepOptionChangeV1::RefitTolerance(tol) => {
                    let mut candidate = self.options;
                    candidate.refit_tolerance = tol;
                    match validate_sweep_options_v1(
                        self.operation,
                        &candidate,
                        self.sections.len().max(1),
                        Some(correlation),
                    ) {
                        Ok(plan) => {
                            candidate.refit_tolerance = plan.refit_tolerance;
                            self.options = candidate;
                            Ok(self.await_current_step(correlation, None, Vec::new()))
                        }
                        Err(err) => Ok(StepV1 {
                            schema_version: SCHEMA_VERSION,
                            correlation,
                            outcome: StepOutcomeV1::Refused {
                                error: err,
                                terminal: false,
                            },
                        }),
                    }
                }
            }
        }

        fn handle_text(
            &mut self,
            correlation: CorrelationV1,
            raw: &str,
        ) -> Result<StepV1, ErrorV1> {
            let trimmed = raw.trim();
            if trimmed.eq_ignore_ascii_case("ChainEdges") {
                return self.handle_option_change(
                    correlation,
                    SweepOptionChangeV1::Unsupported(UnsupportedSweepOptionV1::ChainEdges),
                );
            }
            if trimmed.eq_ignore_ascii_case("Point") {
                return self.handle_option_change(
                    correlation,
                    SweepOptionChangeV1::Unsupported(UnsupportedSweepOptionV1::Point),
                );
            }
            if trimmed.eq_ignore_ascii_case("ClosedSweep") {
                return self.handle_option_change(
                    correlation,
                    SweepOptionChangeV1::Unsupported(UnsupportedSweepOptionV1::ClosedSweep),
                );
            }
            if trimmed.eq_ignore_ascii_case("ShapeBlending") {
                return self.handle_option_change(
                    correlation,
                    SweepOptionChangeV1::Unsupported(UnsupportedSweepOptionV1::ShapeBlending),
                );
            }
            if trimmed.eq_ignore_ascii_case("UntrimmedMiters") {
                return self.handle_option_change(
                    correlation,
                    SweepOptionChangeV1::Unsupported(UnsupportedSweepOptionV1::UntrimmedMiters),
                );
            }
            if trimmed.eq_ignore_ascii_case("Freeform") {
                return self.handle_option_change(
                    correlation,
                    SweepOptionChangeV1::Style(SweepStyleV1::Freeform),
                );
            }
            if trimmed.eq_ignore_ascii_case("Roadlike") {
                return self.handle_option_change(
                    correlation,
                    SweepOptionChangeV1::Style(SweepStyleV1::Roadlike),
                );
            }
            self.bump_request_watermark(correlation)?;
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::Refused {
                    error: ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::Text,
                        format!(
                            "{}: text input cannot resolve curves or service replies",
                            self.operation.command_name()
                        ),
                        true,
                    ),
                    terminal: false,
                },
            })
        }

        fn handle_confirm(&mut self, correlation: CorrelationV1) -> Result<StepV1, ErrorV1> {
            if self.stage != StageV1::SelectSections {
                self.bump_request_watermark(correlation)?;
                return Ok(self.await_current_step(
                    correlation,
                    Some(ErrorV1::new(
                        ErrorCodeV1::WrongRailCount,
                        Some(correlation),
                        FamilyFieldV1::Rails,
                        "Nothing selected",
                        true,
                    )),
                    Vec::new(),
                ));
            }
            if self.sections.is_empty() {
                self.bump_request_watermark(correlation)?;
                return Ok(self.await_current_step(
                    correlation,
                    Some(ErrorV1::new(
                        ErrorCodeV1::UnsupportedSectionCount,
                        Some(correlation),
                        FamilyFieldV1::Sections,
                        "Nothing selected",
                        true,
                    )),
                    Vec::new(),
                ));
            }
            if let Err(terminal_err) = self.validate_supported_section_flow(correlation) {
                self.bump_request_watermark(correlation)?;
                self.stage = StageV1::Closed;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation,
                    outcome: StepOutcomeV1::Refused {
                        error: terminal_err,
                        terminal: true,
                    },
                });
            }
            let section_count = u32::try_from(self.sections.len()).map_err(|_| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Sections,
                    "Sweep: section count overflows u32",
                    false,
                )
            })?;
            let mut request_options = self.options;
            request_options.rail_count = self.operation.expected_rail_count() as u32;
            request_options.section_count = section_count;
            let _ = validate_sweep_options_v1(
                self.operation,
                &request_options,
                self.sections.len(),
                Some(correlation),
            )?;
            // Reserve at least 1 byte for the required non-empty output surface token.
            let reserved_payload = self.held_payload_bytes().and_then(|n| n.checked_add(1));
            check_payload_total(reserved_payload, Some(correlation))?;
            let service_request_id = self.next_service_id;
            let next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::ServiceCorrelation,
                    "Sweep: service request sequence exhausted",
                    false,
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.correlation.session_id,
                    service_request_id,
                    document_id: self.correlation.document_id,
                    base_revision: self.correlation.document_revision,
                    kind: FamilyServiceKindV1::ValidateSweepAndBuild,
                },
                request: FamilyServiceRequestV1::ValidateSweepAndBuild {
                    rails: self.rails.clone(),
                    sections: self.sections.clone(),
                    style: self.style,
                    options: request_options,
                },
            };
            request.validate()?;
            self.bump_request_watermark(correlation)?;
            self.next_service_id = next_service_id;
            self.options = request_options;
            self.stage = StageV1::AwaitService;
            self.pending = Some(request.clone());
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitService { request },
            })
        }

        fn validate_supported_section_flow(
            &self,
            correlation: CorrelationV1,
        ) -> Result<(), ErrorV1> {
            validate_sweep_mode_invariants(
                self.operation,
                self.style,
                &self.rails,
                &self.sections,
                self.options.refit_tolerance > 0.0,
                Some(correlation),
            )
        }

        fn handle_service_reply(
            &mut self,
            correlation: CorrelationV1,
            reply: ServiceReplyV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr_opt = Some(correlation);
            let Some(pending) = self.pending.clone() else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnexpectedService,
                    corr_opt,
                    FamilyFieldV1::ServiceCorrelation,
                    format!(
                        "{}: unsolicited service reply while no request is pending",
                        self.operation.command_name()
                    ),
                    false,
                ));
            };
            validate_service_correlation_identity(&reply.correlation)?;
            if reply.correlation != pending.correlation {
                return Err(ErrorV1::new(
                    ErrorCodeV1::ReplyMismatch,
                    corr_opt,
                    FamilyFieldV1::ServiceCorrelation,
                    format!(
                        "{}: service reply correlation does not match the pending request",
                        self.operation.command_name()
                    ),
                    false,
                ));
            }
            let outcome = match reply.result {
                FamilyServiceResultV1::SweepBuilt {
                    surface,
                    option_plan,
                } => {
                    validate_exact_surface(&surface, corr_opt, ErrorCodeV1::ReplyMismatch)?;
                    validate_option_plan(&option_plan, corr_opt, ErrorCodeV1::ReplyMismatch)?;
                    let FamilyServiceRequestV1::ValidateSweepAndBuild {
                        rails,
                        sections,
                        style,
                        options,
                    } = pending.request;
                    let expected_plan: SweepOptionPlanV1 = validate_sweep_options_v1(
                        self.operation,
                        &options,
                        sections.len(),
                        corr_opt,
                    )?
                    .into();
                    if option_plan != expected_plan {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            corr_opt,
                            FamilyFieldV1::Option,
                            format!(
                                "{}: reply option_plan does not match the requested option plan",
                                self.operation.command_name()
                            ),
                            false,
                        ));
                    }
                    let expected_operands: Vec<OperandRefV1> = rails
                        .iter()
                        .chain(sections.iter())
                        .map(|fact| fact.operand)
                        .collect();
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation,
                        expected_operands,
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::Sweep {
                            rails,
                            sections,
                            style,
                            option_plan,
                            surface,
                        },
                    };
                    plan.validate()?;
                    StepOutcomeV1::Ready { plan }
                }
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    validate_named_refusal(&refusal.error, Some(&pending.correlation), corr_opt)?;
                    StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    }
                }
            };
            self.bump_request_watermark(correlation)?;
            self.pending = None;
            self.stage = StageV1::Closed;
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome,
            })
        }
    }

    // --- Validation helpers -------------------------------------------------

    fn is_nil(id: &[u8; 16]) -> bool {
        id.iter().all(|b| *b == 0)
    }

    type OccurrenceIdentity = (ObjectIdV1, Option<(ObjectIdV1, ComponentKindV1, u32)>);

    fn fact_key(fact: &SweepOperandFactV1) -> OccurrenceIdentity {
        occurrence_identity(fact)
    }

    fn occurrence_identity(fact: &SweepOperandFactV1) -> OccurrenceIdentity {
        (
            fact.operand.object_id,
            fact.operand
                .component
                .map(|c| (c.owner_id, c.kind, c.occurrence)),
        )
    }

    fn validate_correlation_identity(correlation: &CorrelationV1) -> Result<(), ErrorV1> {
        let corr_opt = Some(*correlation);
        if correlation.session_id == 0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                corr_opt,
                FamilyFieldV1::SessionId,
                "Sweep: session_id must be nonzero",
                false,
            ));
        }
        if is_nil(&correlation.document_id) {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                corr_opt,
                FamilyFieldV1::DocumentId,
                "Sweep: document_id must be non-nil",
                false,
            ));
        }
        if correlation.request_id == 0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                corr_opt,
                FamilyFieldV1::RequestId,
                "Sweep: request_id must be nonzero",
                false,
            ));
        }
        Ok(())
    }

    fn validate_service_correlation_identity(
        correlation: &ServiceCorrelationV1,
    ) -> Result<(), ErrorV1> {
        if correlation.session_id == 0
            || correlation.service_request_id == 0
            || is_nil(&correlation.document_id)
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                None,
                FamilyFieldV1::ServiceCorrelation,
                "Sweep: service correlation needs nonzero session_id, nonzero service_request_id, and non-nil document_id",
                false,
            ));
        }
        Ok(())
    }

    fn check_error_correlation_matches(
        error: &ErrorV1,
        expected: &CorrelationV1,
    ) -> Result<(), ErrorV1> {
        if let Some(corr) = &error.correlation {
            if corr.session_id != expected.session_id
                || corr.document_id != expected.document_id
                || corr.document_revision != expected.document_revision
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*expected),
                    FamilyFieldV1::Correlation,
                    "Sweep: nested error correlation does not match step correlation",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn check_record_total(
        total: Option<usize>,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        match total {
            Some(n) if n <= MAX_RECORDS => Ok(()),
            _ => Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                FamilyFieldV1::Operands,
                format!("Sweep: total record count exceeds {MAX_RECORDS}"),
                false,
            )),
        }
    }

    fn check_payload_total(
        total: Option<usize>,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        match total {
            Some(n) if n <= MAX_PAYLOAD_BYTES => Ok(()),
            _ => Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                FamilyFieldV1::Token,
                format!("Sweep: aggregate text/token payload exceeds {MAX_PAYLOAD_BYTES} bytes"),
                false,
            )),
        }
    }

    fn check_text_len(
        len: usize,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if len > MAX_TEXT_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                format!("Sweep: text field exceeds {MAX_TEXT_BYTES} byte limit"),
                false,
            ));
        }
        Ok(())
    }

    fn check_planned_outputs(
        count: usize,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if count > MAX_OUTPUT_INSTANCES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                FamilyFieldV1::Surface,
                format!("Sweep: planned output count exceeds {MAX_OUTPUT_INSTANCES}"),
                false,
            ));
        }
        Ok(())
    }

    fn record_count_operands(operands: &[OperandRefV1]) -> Option<usize> {
        operands.iter().try_fold(0usize, |acc, op| {
            acc.checked_add(1)?
                .checked_add(usize::from(op.component.is_some()))
        })
    }

    fn record_count_facts(facts: &[SweepOperandFactV1]) -> Option<usize> {
        facts.iter().try_fold(0usize, |acc, fact| {
            acc.checked_add(2)?
                .checked_add(usize::from(fact.operand.component.is_some()))
        })
    }

    fn payload_of_facts(facts: &[SweepOperandFactV1]) -> Option<usize> {
        facts.iter().try_fold(0usize, |acc, fact| {
            acc.checked_add(fact.geometry_ref.token.len())
        })
    }

    fn validate_frame(
        frame: &CPlaneFrameV1,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if !frame.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                correlation,
                field,
                "Sweep: construction plane frame contains a non-finite value",
                false,
            ));
        }
        let axes = [frame.x_axis, frame.y_axis, frame.z_axis];
        if axes.iter().any(|a| a.iter().all(|v| *v == 0.0)) {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                field,
                "Sweep: construction plane axes must be non-degenerate",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operand(
        operand: &OperandRefV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if is_nil(&operand.object_id) {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                FamilyFieldV1::Operand,
                "Sweep: operand object_id must be non-nil",
                false,
            ));
        }
        if let Some(comp) = &operand.component {
            if is_nil(&comp.owner_id) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Component,
                    "Sweep: component owner_id must be non-nil",
                    false,
                ));
            }
            if comp.owner_id != operand.object_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Component,
                    "Sweep: component owner_id must match operand object_id",
                    false,
                ));
            }
            if comp.revision != operand.revision {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    correlation,
                    FamilyFieldV1::Component,
                    format!(
                        "Sweep: component revision {} is stale (operand revision {})",
                        comp.revision, operand.revision
                    ),
                    false,
                ));
            }
        }
        Ok(())
    }

    fn record_snapshot_revision(
        revisions: &mut BTreeMap<ObjectIdV1, u64>,
        object_id: ObjectIdV1,
        revision: u64,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if let Some(&existing) = revisions.get(&object_id) {
            if existing != revision {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    correlation,
                    FamilyFieldV1::Operand,
                    format!(
                        "Sweep: operand revision {revision} does not match pinned revision {existing}"
                    ),
                    false,
                ));
            }
        } else {
            revisions.insert(object_id, revision);
        }
        Ok(())
    }

    fn check_operand_not_future(
        operand: &OperandRefV1,
        document_revision: u64,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if operand.revision > document_revision {
            return Err(ErrorV1::new(
                ErrorCodeV1::StaleRevision,
                correlation,
                FamilyFieldV1::Operand,
                format!(
                    "Sweep: operand revision {} exceeds document revision {document_revision}",
                    operand.revision
                ),
                false,
            ));
        }
        Ok(())
    }

    fn check_fact_snapshot_revision(
        fact: &SweepOperandFactV1,
        revisions: &BTreeMap<ObjectIdV1, u64>,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        validate_operand(&fact.operand, correlation)?;
        if let Some(&pinned) = revisions.get(&fact.operand.object_id) {
            if pinned != fact.operand.revision {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    correlation,
                    FamilyFieldV1::Operand,
                    format!(
                        "Sweep: operand revision {} is stale (pinned revision {pinned})",
                        fact.operand.revision
                    ),
                    false,
                ));
            }
        }
        Ok(())
    }

    fn authority_supports_geometry(authority: ExactAuthorityV1, kind: GeometryKindV1) -> bool {
        match authority {
            ExactAuthorityV1::OcctMasterWithRecipe => true,
            ExactAuthorityV1::ExactNurbsWithRecipe => matches!(
                kind,
                GeometryKindV1::Curve | GeometryKindV1::Surface | GeometryKindV1::Polysurface
            ),
            ExactAuthorityV1::ExactPlanarWithRecipe => kind == GeometryKindV1::Surface,
        }
    }

    fn validate_curve_fact(
        fact: &SweepOperandFactV1,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        validate_operand(&fact.operand, correlation)?;
        if let Some(comp) = &fact.operand.component {
            if comp.kind != ComponentKindV1::Edge {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::Component,
                    "Sweep: only whole curves or edge components can be rails or sections",
                    true,
                ));
            }
        }
        if !fact.is_curve || fact.geometry_ref.geometry_kind != GeometryKindV1::Curve {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                correlation,
                field,
                "Sweep: selected geometry is not an exact curve",
                true,
            ));
        }
        if !authority_supports_geometry(
            fact.geometry_ref.authority,
            fact.geometry_ref.geometry_kind,
        ) {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                correlation,
                FamilyFieldV1::GeometryRef,
                "Sweep: exact authority cannot represent a curve",
                true,
            ));
        }
        if !fact.geometry_ref.recipe_valid {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                correlation,
                FamilyFieldV1::GeometryRef,
                "Sweep: curve exact reference has no valid recipe",
                true,
            ));
        }
        if fact.geometry_ref.token.is_empty() {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                FamilyFieldV1::GeometryRef,
                "Sweep: curve exact reference token cannot be empty",
                true,
            ));
        }
        Ok(())
    }

    fn validate_exact_surface(
        surface: &ExactRefV1,
        correlation: Option<CorrelationV1>,
        code: ErrorCodeV1,
    ) -> Result<(), ErrorV1> {
        if !matches!(
            surface.geometry_kind,
            GeometryKindV1::Surface | GeometryKindV1::Polysurface
        ) {
            return Err(ErrorV1::new(
                code,
                correlation,
                FamilyFieldV1::Surface,
                "Sweep: built exact geometry must be a surface or polysurface",
                false,
            ));
        }
        if !authority_supports_geometry(surface.authority, surface.geometry_kind) {
            return Err(ErrorV1::new(
                code,
                correlation,
                FamilyFieldV1::Surface,
                "Sweep: exact authority cannot represent a surface",
                false,
            ));
        }
        if !surface.recipe_valid {
            return Err(ErrorV1::new(
                code,
                correlation,
                FamilyFieldV1::Surface,
                "Sweep: built surface exact reference has no valid recipe",
                false,
            ));
        }
        if surface.token.is_empty() {
            return Err(ErrorV1::new(
                code,
                correlation,
                FamilyFieldV1::Surface,
                "Sweep: built surface exact reference token cannot be empty",
                false,
            ));
        }
        Ok(())
    }

    fn validate_option_plan(
        option_plan: &SweepOptionPlanV1,
        correlation: Option<CorrelationV1>,
        code: ErrorCodeV1,
    ) -> Result<(), ErrorV1> {
        if !option_plan.refit_tolerance.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                correlation,
                FamilyFieldV1::Option,
                "Sweep: option_plan.refit_tolerance must be finite",
                false,
            ));
        }
        if option_plan.rail_count != 1 && option_plan.rail_count != 2 {
            return Err(ErrorV1::new(
                ErrorCodeV1::WrongRailCount,
                correlation,
                FamilyFieldV1::Option,
                "Sweep rail_count must be 1 (Sweep1) or 2 (Sweep2)",
                false,
            ));
        }
        if option_plan.refit_tolerance < 0.0
            || option_plan.refit_tolerance > MAX_REFIT_TOLERANCE
            || (option_plan.refit_enabled && option_plan.refit_tolerance <= 0.0)
            || (!option_plan.refit_enabled && option_plan.refit_tolerance != 0.0)
        {
            return Err(ErrorV1::new(
                code,
                correlation,
                FamilyFieldV1::Option,
                "Sweep: inconsistent option_plan refit state",
                false,
            ));
        }
        Ok(())
    }

    fn validate_sweep_mode_invariants(
        operation: SweepOperationV1,
        style: SweepStyleV1,
        rails: &[SweepOperandFactV1],
        sections: &[SweepOperandFactV1],
        refit_enabled: bool,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let count = sections.len();
        match operation {
            SweepOperationV1::Sweep2 => {
                if style != SweepStyleV1::Freeform {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::SweepOptionRefused,
                        correlation,
                        FamilyFieldV1::Option,
                        format!("Sweep2: the {} option is not implemented yet", style.name()),
                        false,
                    ));
                }
                if count != 1 {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedSectionCount,
                        correlation,
                        FamilyFieldV1::Sections,
                        format!(
                            "Sweep2: sweeping through {count} cross-sections is not implemented yet -- one cross-section is. Nothing was created."
                        ),
                        false,
                    ));
                }
                Ok(())
            }
            SweepOperationV1::Sweep1 => {
                if count == 1 {
                    return Ok(());
                }
                if !(2..=4).contains(&count) || style != SweepStyleV1::Freeform {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedSectionCount,
                        correlation,
                        FamilyFieldV1::Sections,
                        format!(
                            "Sweep1: {} with {count} cross-sections is not implemented yet; bounded Freeform supports two to four. Nothing was created.",
                            style.name()
                        ),
                        false,
                    ));
                }
                if refit_enabled {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::SweepOptionRefused,
                        correlation,
                        FamilyFieldV1::Option,
                        "Sweep1: RefitRail is not implemented yet for multi-section Freeform sweeps. Nothing was created.",
                        false,
                    ));
                }
                if rails
                    .iter()
                    .chain(sections.iter())
                    .any(|fact| fact.operand.component.is_some())
                {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        correlation,
                        FamilyFieldV1::Component,
                        "Sweep1: multi-section components are not implemented yet; use whole curves",
                        false,
                    ));
                }
                Ok(())
            }
        }
    }

    fn validate_sweep_role_lists(
        operation: SweepOperationV1,
        rails: &[SweepOperandFactV1],
        sections: &[SweepOperandFactV1],
        document_revision: Option<u64>,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if rails.len() != operation.expected_rail_count() {
            return Err(ErrorV1::new(
                ErrorCodeV1::WrongRailCount,
                correlation,
                FamilyFieldV1::Rails,
                format!(
                    "{}: expected {} rail(s) (got {})",
                    operation.command_name(),
                    operation.expected_rail_count(),
                    rails.len()
                ),
                false,
            ));
        }
        if sections.is_empty()
            || (operation == SweepOperationV1::Sweep2 && sections.len() != 1)
            || (operation == SweepOperationV1::Sweep1 && !(1..=4).contains(&sections.len()))
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedSectionCount,
                correlation,
                FamilyFieldV1::Sections,
                format!(
                    "{}: unsupported cross-section count {}",
                    operation.command_name(),
                    sections.len()
                ),
                false,
            ));
        }
        let mut object_revisions = BTreeMap::new();
        let mut rail_keys = BTreeSet::new();
        for rail in rails {
            if rail.role != OperandRoleV1::Rail {
                return Err(ErrorV1::new(
                    ErrorCodeV1::RailSectionRoleLeak,
                    correlation,
                    FamilyFieldV1::Rails,
                    "Sweep: rail list contains a section-roled operand",
                    false,
                ));
            }
            validate_curve_fact(rail, correlation, FamilyFieldV1::Rails)?;
            if let Some(doc_rev) = document_revision {
                check_operand_not_future(&rail.operand, doc_rev, correlation)?;
            }
            record_snapshot_revision(
                &mut object_revisions,
                rail.operand.object_id,
                rail.operand.revision,
                correlation,
            )?;
            if !rail_keys.insert(occurrence_identity(rail)) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Rails,
                    "Sweep: duplicate rail occurrence",
                    false,
                ));
            }
        }
        let mut section_keys = BTreeSet::new();
        for section in sections {
            if section.role != OperandRoleV1::Section {
                return Err(ErrorV1::new(
                    ErrorCodeV1::RailSectionRoleLeak,
                    correlation,
                    FamilyFieldV1::Sections,
                    "Sweep: section list contains a rail-roled operand",
                    false,
                ));
            }
            validate_curve_fact(section, correlation, FamilyFieldV1::Sections)?;
            if let Some(doc_rev) = document_revision {
                check_operand_not_future(&section.operand, doc_rev, correlation)?;
            }
            record_snapshot_revision(
                &mut object_revisions,
                section.operand.object_id,
                section.operand.revision,
                correlation,
            )?;
            let key = occurrence_identity(section);
            if rail_keys.contains(&key) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::RailSectionRoleLeak,
                    correlation,
                    FamilyFieldV1::Sections,
                    "Sweep: rail curve leaked into cross-sections",
                    false,
                ));
            }
            if !section_keys.insert(key) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Sections,
                    "Sweep: duplicate section occurrence",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_named_refusal(
        error: &ErrorV1,
        service_correlation: Option<&ServiceCorrelationV1>,
        step_correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        error.validate()?;
        if let (Some(inner), Some(expected)) = (&error.correlation, service_correlation) {
            if inner.session_id != expected.session_id
                || inner.document_id != expected.document_id
                || inner.document_revision != expected.base_revision
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::ReplyMismatch,
                    step_correlation,
                    FamilyFieldV1::NamedRefusal,
                    "Sweep: named refusal correlation does not match service reply correlation",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_sweep_options_v1(
        operation: SweepOperationV1,
        options: &SweepOptionsV1,
        section_count: usize,
        correlation: Option<CorrelationV1>,
    ) -> Result<SweepOptionPlan, ErrorV1> {
        if !options.refit_tolerance.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                correlation,
                FamilyFieldV1::Option,
                "Sweep: refit_tolerance must be finite",
                false,
            ));
        }
        if options.rail_count as usize != operation.expected_rail_count() {
            return Err(ErrorV1::new(
                ErrorCodeV1::WrongRailCount,
                correlation,
                FamilyFieldV1::Option,
                format!(
                    "{}: rail_count must be {} (got {})",
                    operation.command_name(),
                    operation.expected_rail_count(),
                    options.rail_count
                ),
                false,
            ));
        }
        let req = SweepOptionRequest {
            rail_count: options.rail_count,
            section_count,
            closed_sweep: options.closed_sweep,
            has_start_point: options.has_start_point,
            has_end_point: options.has_end_point,
            maintain_height: options.maintain_height,
            refit_tolerance: options.refit_tolerance,
        };
        validate_sweep_options(req).map_err(|err| map_sweep_option_error(err, correlation))
    }

    fn map_sweep_option_error(
        err: SweepOptionError,
        correlation: Option<CorrelationV1>,
    ) -> ErrorV1 {
        let (code, msg) = match err {
            SweepOptionError::InvalidRailCount => (
                ErrorCodeV1::WrongRailCount,
                "Sweep rail_count must be 1 (Sweep1) or 2 (Sweep2)",
            ),
            SweepOptionError::AllPointSections => (
                ErrorCodeV1::UnsupportedSectionCount,
                "Sweep requires at least one cross-section curve (all-point sweep is not supported)",
            ),
            SweepOptionError::ClosedNotImplemented => (
                ErrorCodeV1::SweepOptionRefused,
                "ClosedSweep is not implemented yet",
            ),
            SweepOptionError::PointNotImplemented => (
                ErrorCodeV1::SweepOptionRefused,
                "Point is not implemented yet",
            ),
            SweepOptionError::MaintainHeightSweep1 => (
                ErrorCodeV1::SweepOptionRefused,
                "MaintainHeight is only supported for Sweep2",
            ),
            SweepOptionError::InvalidRefitTolerance => (
                ErrorCodeV1::SweepOptionRefused,
                "RefitRail/RefitRails tolerance must be a positive finite number (or 0 to disable)",
            ),
            SweepOptionError::InvalidStationsOrSpan => (
                ErrorCodeV1::SweepOptionRefused,
                "Sweep station count, rail length, or rail span is invalid or degenerate",
            ),
            SweepOptionError::RefitNotConverged => (
                ErrorCodeV1::SweepOptionRefused,
                "RefitRail/RefitRails could not fit the rail within tolerance",
            ),
        };
        ErrorV1::new(code, correlation, FamilyFieldV1::Option, msg, true)
    }
}
