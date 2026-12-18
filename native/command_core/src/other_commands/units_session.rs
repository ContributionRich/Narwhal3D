//! Offline V1 standard-unit consent and tolerance session for `Units` (#726).
//!
//! Public source authority: `narwhal3d/commands.py` (`UnitsCmd`),
//! `narwhal3d/model.py` (`set_unit_system`, `set_absolute_tolerance`),
//! `native/pure_core/src/unit_ops.rs` (`narwhal_pure_core_unit_ops_parse`,
//! `narwhal_pure_core_unit_ops_scale`), `native/pure_core/src/units_layer_states.rs`
//! (`custom_unit_conversion_factor`), and `native/command_core/src/protocol.rs`
//! (`Descriptor` / `Descriptor::validate`).
//!
//! # Behaviour Preserved from Source
//!
//! - Standard-unit prompt: `Model units <<current>>:` (`UnitsCmd.begin`), with
//!   optional `AbsoluteTolerance` (> 0.0, finite).
//! - Entering `CustomUnits` (or `"Custom"`, or beginning with
//!   `UnitsOperationV1::CustomUnits`) refuses explicitly with
//!   `ErrorCodeV1::CustomUnitRouteExcluded` and closes cleanly rather than
//!   silently converting to a standard unit.
//! - `Enter` at the unit prompt keeps the current standard unit, allowing an
//!   `AbsoluteTolerance`-only change with no conversion service request and no
//!   geometry scaling.
//! - If neither unit nor tolerance changes, completes with `StepOutcomeV1::NoChange`
//!   and emits no `PlanV1`.
//! - If the standard unit changes on an empty document (`document_nonempty == false`),
//!   no scale consent is requested and no geometry scaling is planned
//!   (`scale_geometry: false`, `conversion_factor: None`, `consent: NotNeeded`).
//! - If the standard unit changes on a populated document (`document_nonempty == true`),
//!   the session first dispatches `ResolveStandardConversion { from, to }`, then
//!   prompts for geometry-scaling consent (`Model units change from <from> to <to>,
//!   scale model by <factor>? <Yes>:`):
//!   - `Yes` or `Enter` (default Yes, MEASURED `UnitsCmd._enter_default`) emits a
//!     settings-plus-exact-transform intent (`scale_geometry: true`,
//!     `conversion_factor: Some(factor)`). When no explicit `AbsoluteTolerance`
//!     override was provided, `absolute_tolerance` scales by `factor`
//!     (`narwhal3d/model.py:1219`); an explicit `AbsoluteTolerance` override is
//!     kept in the new unit (`narwhal3d/commands.py:21742-21743`).
//!   - `No` emits a settings-only intent (`scale_geometry: false`,
//!     `conversion_factor: None`).
//!   - `Cancel` closes the session as `StepOutcomeV1::Cancelled` with no plan.
//!
//! # Honest Activation Boundary
//!
//! This module is an **offline Rust library foundation** under [`v1`], not a
//! C ABI export, production `CommandId`, document store, or runtime activation.
//! Model settings and exact geometry scaling remain external.
//!
//! # OURS Compatibility Choices
//!
//! - The V1 schema version, correlation/service-correlation rules, and resource
//!   limits (`MAX_RECORDS`, `MAX_OUTPUT_INSTANCES`, `MAX_TEXT_BYTES`,
//!   `MAX_PAYLOAD_BYTES`) are OURS bounds, not reference CAD limits.
//! - Standard unit parsing via `narwhal_pure_core::unit_ops` is bounded at 4,096
//!   Unicode codepoints; inputs within `MAX_TEXT_BYTES` exceeding 4,096
//!   codepoints are diagnosed as retryable `UnknownStandardUnit`.

pub mod v1 {
    use crate::protocol::{Descriptor, OptionKind, OptionSpec, StepKind, Value};
    use narwhal_pure_core::detmath::DetMath;
    use narwhal_pure_core::numparse::UNIT_SYSTEM_MM;
    use narwhal_pure_core::options_coerce::{parse_bool, strip_py};
    use narwhal_pure_core::unit_ops::{
        narwhal_pure_core_unit_ops_parse, narwhal_pure_core_unit_ops_scale, OK as UNIT_OPS_OK,
    };
    use narwhal_pure_core::units_layer_states::custom_unit_conversion_factor;

    /// Supported V1 schema version for all inputs, events, service messages,
    /// steps, plans, and errors in this module.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 bound: maximum total records across nested operand, component,
    /// result, and action lists.
    pub const MAX_RECORDS: usize = 65_536;

    /// OURS V1 bound: maximum planned output instances. `Units` modifies
    /// settings and optionally scales existing objects in place (0 new instances).
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS V1 bound: maximum UTF-8 byte length of any single text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;

    /// OURS V1 bound: maximum aggregate text/blob/token payload bytes across a
    /// single envelope.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    /// MEASURED (`narwhal3d/commands.py:21605`): diagnostic for nonpositive tolerance.
    pub const MSG_INVALID_TOLERANCE: &str =
        "Units: the absolute tolerance must be greater than zero";

    /// MEASURED (`narwhal3d/commands.py:21706`): diagnostic for invalid consent answer.
    pub const MSG_INVALID_CONSENT: &str = "Units: answer Yes or No";

    /// OURS: diagnostic when the excluded `CustomUnits` route is requested.
    pub const MSG_CUSTOM_UNIT_EXCLUDED: &str =
        "Units: CustomUnits route is outside this standard-unit slice";

    const CUSTOM_UNITS_ID: u32 = 24;
    const NIL_ID: [u8; 16] = [0u8; 16];

    /// Three-dimensional coordinate triple.
    pub type Point3 = [f64; 3];

    /// Non-nil 16-byte stable object identifier.
    pub type ObjectIdV1 = [u8; 16];

    /// Non-nil 16-byte stable document identifier.
    pub type DocumentIdV1 = [u8; 16];

    /// Non-nil 16-byte stable group identifier.
    pub type GroupIdV1 = [u8; 16];

    /// Non-nil 16-byte stable layer identifier.
    pub type LayerIdV1 = [u8; 16];

    /// Session-local request correlation metadata.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: DocumentIdV1,
        pub document_revision: u64,
    }

    /// Sub-object component kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Stable reference to a sub-object component.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Stable reference to a document operand preserving object ID and revision.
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

    /// Fixed-scale standard unit systems matching `narwhal_pure_core::numparse::UNIT_SYSTEM_MM`
    /// in declaration order (`CustomUnits`, `None`, and `Unset` are excluded).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum UnitV1 {
        Angstroms,
        Nanometers,
        Microns,
        Millimeters,
        Centimeters,
        Decimeters,
        Meters,
        Dekameters,
        Hectometers,
        Kilometers,
        Megameters,
        Gigameters,
        Microinches,
        Mils,
        Inches,
        Feet,
        Yards,
        Miles,
        PrinterPoints,
        PrinterPicas,
        NauticalMiles,
        AstronomicalUnits,
        LightYears,
        Parsecs,
    }

    impl UnitV1 {
        /// Index in `narwhal_pure_core::numparse::UNIT_SYSTEM_MM` and `unit_ops`.
        pub const fn unit_ops_index(self) -> usize {
            match self {
                Self::Angstroms => 0,
                Self::Nanometers => 1,
                Self::Microns => 2,
                Self::Millimeters => 3,
                Self::Centimeters => 4,
                Self::Decimeters => 5,
                Self::Meters => 6,
                Self::Dekameters => 7,
                Self::Hectometers => 8,
                Self::Kilometers => 9,
                Self::Megameters => 10,
                Self::Gigameters => 11,
                Self::Microinches => 12,
                Self::Mils => 13,
                Self::Inches => 14,
                Self::Feet => 15,
                Self::Yards => 16,
                Self::Miles => 17,
                Self::PrinterPoints => 18,
                Self::PrinterPicas => 19,
                Self::NauticalMiles => 20,
                Self::AstronomicalUnits => 21,
                Self::LightYears => 22,
                Self::Parsecs => 23,
            }
        }

        /// Converts a `pure_core::unit_ops` standard unit ID (`0..24`) into [`UnitV1`].
        pub const fn from_unit_ops_id(id: u32) -> Option<Self> {
            match id {
                0 => Some(Self::Angstroms),
                1 => Some(Self::Nanometers),
                2 => Some(Self::Microns),
                3 => Some(Self::Millimeters),
                4 => Some(Self::Centimeters),
                5 => Some(Self::Decimeters),
                6 => Some(Self::Meters),
                7 => Some(Self::Dekameters),
                8 => Some(Self::Hectometers),
                9 => Some(Self::Kilometers),
                10 => Some(Self::Megameters),
                11 => Some(Self::Gigameters),
                12 => Some(Self::Microinches),
                13 => Some(Self::Mils),
                14 => Some(Self::Inches),
                15 => Some(Self::Feet),
                16 => Some(Self::Yards),
                17 => Some(Self::Miles),
                18 => Some(Self::PrinterPoints),
                19 => Some(Self::PrinterPicas),
                20 => Some(Self::NauticalMiles),
                21 => Some(Self::AstronomicalUnits),
                22 => Some(Self::LightYears),
                23 => Some(Self::Parsecs),
                _ => None,
            }
        }

        /// Canonical `UnitSystem` name from `narwhal_pure_core::numparse::UNIT_SYSTEM_MM`.
        pub fn canonical_name(self) -> &'static str {
            UNIT_SYSTEM_MM
                .get(self.unit_ops_index())
                .map(|(name, _)| *name)
                .unwrap_or("Millimeters")
        }

        /// Millimetres per one unit from `narwhal_pure_core::numparse::UNIT_SYSTEM_MM`.
        pub fn mm_scale(self) -> f64 {
            UNIT_SYSTEM_MM
                .get(self.unit_ops_index())
                .map(|(_, mm)| *mm)
                .unwrap_or(1.0)
        }
    }

    /// Computes and validates the standard unit conversion factor (`from` -> `to`)
    /// using `narwhal_pure_core::unit_ops::narwhal_pure_core_unit_ops_scale` and
    /// `narwhal_pure_core::units_layer_states::custom_unit_conversion_factor`.
    pub fn resolve_standard_conversion_factor(from: UnitV1, to: UnitV1) -> Result<f64, ErrorV1> {
        let sf = from.mm_scale();
        let st = to.mm_scale();
        let mut out = f64::NAN;
        // SAFETY: `&mut out` is a valid, aligned, writable `f64` out-parameter.
        let rc = unsafe { narwhal_pure_core_unit_ops_scale(1.0, sf, st, &mut out) };
        if rc != UNIT_OPS_OK || !out.is_finite() || out <= 0.0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                None,
                FamilyFieldV1::ConversionFactor,
                "standard unit conversion scale evaluation failed",
                false,
            ));
        }
        let Some(validated) = custom_unit_conversion_factor(sf, st) else {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                None,
                FamilyFieldV1::ConversionFactor,
                "standard unit conversion factor failed validation",
                false,
            ));
        };
        if !validated.is_finite() || validated <= 0.0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                None,
                FamilyFieldV1::ConversionFactor,
                "standard unit conversion factor is non-finite or non-positive",
                false,
            ));
        }
        Ok(out)
    }

    /// Operation admitted at [`Session::begin`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum UnitsOperationV1 {
        Units,
        CustomUnits,
    }

    /// Initial command options supplied with [`FamilyInputV1`].
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct UnitsOptionsV1 {
        pub absolute_tolerance: Option<f64>,
    }

    /// Family-specific initial snapshot for `Units`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: UnitsOperationV1,
        pub current_standard_unit: UnitV1,
        pub current_tolerance: f64,
        pub document_nonempty: bool,
        pub options: UnitsOptionsV1,
    }

    /// Versioned initial snapshot passed to [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Explicit Yes/No geometry-scaling consent answer.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ScaleConsentV1 {
        Yes,
        No,
    }

    /// Family-typed user actions/options for `Units`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum FamilyEventV1 {
        StandardUnit(UnitV1),
        CustomUnits,
        AbsoluteTolerance(f64),
        ScaleConsent(ScaleConsentV1),
        Enter,
    }

    /// Parsed interactive user input variants for [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        Family(FamilyEventV1),
    }

    /// Service kind discriminator for `ServiceCorrelationV1`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveStandardConversion,
        /// OURS: distinct kind for wrong-kind refusal control testing.
        UnexpectedKindControl,
    }

    /// Correlation metadata binding one pending service request to its exact reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: DocumentIdV1,
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Family service request variant emitted via [`StepOutcomeV1::AwaitService`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        ResolveStandardConversion { from: UnitV1, to: UnitV1 },
    }

    /// Versioned service request envelope.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Family service reply payload consumed by [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        StandardConversion { factor: f64 },
        NamedRefusal { error: ErrorV1 },
    }

    /// Versioned service reply envelope.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Event payload distinguishing parsed user input from a service reply.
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

    /// Prompt state emitted while awaiting user input.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPromptV1 {
        ModelUnits {
            text: String,
            current_unit: UnitV1,
            staged_tolerance: f64,
        },
        ScaleConsent {
            text: String,
            from: UnitV1,
            to: UnitV1,
            conversion_factor: f64,
            staged_tolerance: f64,
        },
    }

    /// Declared source-compatible session actions offered at the current prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        SetAbsoluteTolerance,
        EnterKeepUnit,
        AcceptScaleConsent,
        DeclineScaleConsent,
        EnterDefaultYes,
        Cancel,
    }

    /// Reason a `Units` session closes with no document settings or geometry change.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyNoChangeV1 {
        Unchanged {
            unit: UnitV1,
            tolerance: f64,
            message: String,
        },
    }

    /// Document history intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Provenance of geometry-scaling consent recorded in [`FamilyPlanV1::Units`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ScaleConsentRecordV1 {
        NotNeeded,
        Yes { event_request_id: u64 },
        No { event_request_id: u64 },
        EnterDefaultYes { event_request_id: u64 },
    }

    /// Family-specific immutable execution intent for `Units`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        Units {
            from: UnitV1,
            to: UnitV1,
            absolute_tolerance: f64,
            scale_geometry: bool,
            conversion_factor: Option<f64>,
            consent: ScaleConsentRecordV1,
        },
    }

    /// Complete immutable V1 plan intent emitted on [`StepOutcomeV1::Ready`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<ObjectIdV1>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    /// Typed error codes for structural, correlation, service, and `Units`-family rejections.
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
        InvalidTolerance,
        UnknownStandardUnit,
        CustomUnitRouteExcluded,
    }

    /// Typed field discriminator identifying which part of an envelope failed validation.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        Operands,
        Frame,
        Operation,
        CurrentTolerance,
        AbsoluteTolerance,
        UnitInput,
        ScaleConsent,
        ConversionFactor,
        EventValue,
        ServiceReply,
        Plan,
        Session,
    }

    /// Versioned structured error returned on rejection or non-success refusal outcomes.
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

    #[derive(Clone, Debug, PartialEq)]
    enum Phase {
        AwaitUnit,
        AwaitConversion {
            target_unit: UnitV1,
            pending: ServiceRequestV1,
        },
        AwaitScaleConsent {
            target_unit: UnitV1,
            conversion_factor: f64,
        },
        Closed,
    }

    /// Offline V1 state machine for `Units` standard-unit consent and tolerance updates.
    ///
    /// Each `Session` owns its own request watermark, staged tolerance override,
    /// and service-request counter; independent sessions share no mutable state.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        session_id: u64,
        document_id: DocumentIdV1,
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        current_standard_unit: UnitV1,
        current_tolerance: f64,
        staged_tolerance: Option<f64>,
        document_nonempty: bool,
        operands: Vec<OperandRefV1>,
        phase: Phase,
    }

    impl PlanV1 {
        /// Validates all V1 structural, version, identity, bounds, finiteness, and
        /// consent invariants for an emitted `Units` plan.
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
                    "Units plan requires ExistingSingleRecordOnApply history intent",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Plan,
                    "Units plan must not consume document objects",
                    false,
                ));
            }
            let mut records = 0usize;
            validate_operands(&self.expected_operands, &mut records, corr)?;

            // Units emits 0 new object instances; enforce the shared output bound explicitly.
            let planned_outputs = 0usize;
            if planned_outputs > MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "planned output instances exceed limit",
                    false,
                ));
            }

            let FamilyPlanV1::Units {
                from,
                to,
                absolute_tolerance,
                scale_geometry,
                conversion_factor,
                consent,
            } = self.family;

            if !absolute_tolerance.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    corr,
                    FamilyFieldV1::AbsoluteTolerance,
                    "plan absolute_tolerance must be finite",
                    false,
                ));
            }
            if absolute_tolerance <= 0.0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidTolerance,
                    corr,
                    FamilyFieldV1::AbsoluteTolerance,
                    MSG_INVALID_TOLERANCE,
                    false,
                ));
            }

            if let Some(factor) = conversion_factor {
                if !factor.is_finite() {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::ConversionFactor,
                        "plan conversion_factor must be finite",
                        false,
                    ));
                }
                if factor <= 0.0 {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::ConversionFactor,
                        "plan conversion_factor must be strictly positive",
                        false,
                    ));
                }
                if !conversion_factor_matches(from, to, factor)? {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::ConversionFactor,
                        "plan conversion_factor does not match standard unit pair",
                        false,
                    ));
                }
            }

            match consent {
                ScaleConsentRecordV1::NotNeeded => {
                    if scale_geometry || conversion_factor.is_some() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::ScaleConsent,
                            "geometry scaling requires explicit or Enter-default Yes consent",
                            false,
                        ));
                    }
                }
                ScaleConsentRecordV1::Yes { event_request_id }
                | ScaleConsentRecordV1::EnterDefaultYes { event_request_id } => {
                    if event_request_id < 4 || event_request_id != self.correlation.request_id {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::OutOfOrderRequest,
                            corr,
                            FamilyFieldV1::ScaleConsent,
                            "consent event_request_id must match plan request_id (>= 4)",
                            false,
                        ));
                    }
                    if from == to || !scale_geometry || conversion_factor.is_none() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::ScaleConsent,
                            "Yes/EnterDefaultYes consent requires changed unit, scale_geometry=true, and conversion_factor",
                            false,
                        ));
                    }
                }
                ScaleConsentRecordV1::No { event_request_id } => {
                    if event_request_id < 4 || event_request_id != self.correlation.request_id {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::OutOfOrderRequest,
                            corr,
                            FamilyFieldV1::ScaleConsent,
                            "consent event_request_id must match plan request_id (>= 4)",
                            false,
                        ));
                    }
                    if from == to || scale_geometry || conversion_factor.is_some() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::ScaleConsent,
                            "No consent requires changed unit, scale_geometry=false, and no conversion_factor",
                            false,
                        ));
                    }
                }
            }

            Ok(())
        }
    }

    impl Session {
        /// Validates the complete V1 initial snapshot and constructs an independent
        /// `Session` together with its first [`StepV1`].
        ///
        /// Validates `schema_version`, frame/tolerance finiteness, resource bounds,
        /// identity/revision, request sequence (`1`), and `protocol::Descriptor`
        /// before constructing a session. Callers starting a new session after
        /// cancelling an earlier pending service on the same document revision
        /// must supply a fresh `session_id` so delayed replies cannot correlate.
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

            // Validate bounds and finiteness before identity, sequence, and allocations.
            let mut records = 0usize;
            if let Some(frame) = &input.frame {
                validate_frame(frame, corr)?;
            }
            if !input.family.current_tolerance.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    corr,
                    FamilyFieldV1::CurrentTolerance,
                    "current_tolerance must be finite",
                    false,
                ));
            }
            if let Some(tol) = input.family.options.absolute_tolerance {
                if !tol.is_finite() {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::AbsoluteTolerance,
                        "options.absolute_tolerance must be finite",
                        false,
                    ));
                }
            }
            validate_operands(&input.operands, &mut records, corr)?;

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

            if input.family.current_tolerance <= 0.0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidTolerance,
                    corr,
                    FamilyFieldV1::CurrentTolerance,
                    MSG_INVALID_TOLERANCE,
                    false,
                ));
            }
            if let Some(tol) = input.family.options.absolute_tolerance {
                if tol <= 0.0 {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidTolerance,
                        corr,
                        FamilyFieldV1::AbsoluteTolerance,
                        MSG_INVALID_TOLERANCE,
                        false,
                    ));
                }
            }

            let staged_tolerance = input.family.options.absolute_tolerance;
            let effective_tol = staged_tolerance.unwrap_or(input.family.current_tolerance);
            let descriptor =
                build_units_descriptor(input.family.current_standard_unit, effective_tol);
            if descriptor.validate().is_err() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Session,
                    "internal Units descriptor validation failed",
                    false,
                ));
            }

            if input.family.operation == UnitsOperationV1::CustomUnits {
                let closed = Self {
                    session_id: input.correlation.session_id,
                    document_id: input.correlation.document_id,
                    document_revision: input.correlation.document_revision,
                    last_request_id: 1,
                    next_service_request_id: 1,
                    current_standard_unit: input.family.current_standard_unit,
                    current_tolerance: input.family.current_tolerance,
                    staged_tolerance,
                    document_nonempty: input.family.document_nonempty,
                    operands: input.operands,
                    phase: Phase::Closed,
                };
                let error = ErrorV1::new(
                    ErrorCodeV1::CustomUnitRouteExcluded,
                    corr,
                    FamilyFieldV1::Operation,
                    MSG_CUSTOM_UNIT_EXCLUDED,
                    false,
                );
                return Ok((
                    closed,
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

            let session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                current_standard_unit: input.family.current_standard_unit,
                current_tolerance: input.family.current_tolerance,
                staged_tolerance,
                document_nonempty: input.family.document_nonempty,
                operands: input.operands,
                phase: Phase::AwaitUnit,
            };
            let prompt_text = descriptor
                .steps
                .first()
                .map(|(p, _)| p.clone())
                .unwrap_or_else(|| unit_prompt_text(session.current_standard_unit));
            let step = StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: input.correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::ModelUnits {
                        text: prompt_text,
                        current_unit: session.current_standard_unit,
                        staged_tolerance: session.effective_tolerance(),
                    },
                    diagnostic: None,
                    actions: unit_prompt_actions(),
                },
            };
            Ok((session, step))
        }

        /// Advances a live session with one versioned user event or service reply.
        ///
        /// A closed session is checked first. On any `Err` rejection, neither
        /// session state nor the accepted-request watermark is modified.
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

            // 2. Validate event envelope version, bounds, and finiteness before identity/sequence.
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

            // 4. Dispatch by current phase. Mutate self only after all checks succeed.
            match self.phase.clone() {
                Phase::Closed => Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    corr,
                    FamilyFieldV1::Session,
                    "session is already complete",
                    false,
                )),
                Phase::AwaitUnit => self.feed_unit(event),
                Phase::AwaitConversion {
                    target_unit,
                    pending,
                } => self.feed_conversion_reply(event, target_unit, pending),
                Phase::AwaitScaleConsent {
                    target_unit,
                    conversion_factor,
                } => self.feed_scale_consent(event, target_unit, conversion_factor),
            }
        }

        fn feed_unit(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let parsed = match event.value {
                EventValueV1::ServiceReply(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnexpectedService,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "unexpected service reply while awaiting Model units input",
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
                ParsedInputV1::Family(FamilyEventV1::AbsoluteTolerance(tol)) => {
                    self.apply_tolerance_option(event.correlation, tol, None)
                }
                ParsedInputV1::Enter | ParsedInputV1::Family(FamilyEventV1::Enter) => {
                    self.complete_unit_selection(event.correlation, self.current_standard_unit)
                }
                ParsedInputV1::Family(FamilyEventV1::StandardUnit(unit)) => {
                    self.complete_unit_selection(event.correlation, unit)
                }
                ParsedInputV1::Family(FamilyEventV1::CustomUnits) => {
                    self.refuse_custom_units(event.correlation)
                }
                ParsedInputV1::Family(FamilyEventV1::ScaleConsent(_)) => Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::ScaleConsent,
                    "ScaleConsent received before a unit change was requested",
                    false,
                )),
                ParsedInputV1::Text(raw) => match parse_unit_text(&raw, corr) {
                    Ok(ParsedUnitText::KeepCurrent) => {
                        self.complete_unit_selection(event.correlation, self.current_standard_unit)
                    }
                    Ok(ParsedUnitText::Standard(unit)) => {
                        self.complete_unit_selection(event.correlation, unit)
                    }
                    Ok(ParsedUnitText::CustomUnits) => self.refuse_custom_units(event.correlation),
                    Err(diag_err) if diag_err.retryable => {
                        // Retryable unit parsing error stays at the Model units prompt.
                        self.last_request_id = event.correlation.request_id;
                        Ok(self.unit_await_step(event.correlation, Some(diag_err)))
                    }
                    Err(err) => Err(err),
                },
                ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) | ParsedInputV1::Select(_) => {
                    self.last_request_id = event.correlation.request_id;
                    let diag = ErrorV1::new(
                        ErrorCodeV1::UnknownStandardUnit,
                        corr,
                        FamilyFieldV1::UnitInput,
                        "Units: expected a standard unit name, Enter, or AbsoluteTolerance",
                        true,
                    );
                    Ok(self.unit_await_step(event.correlation, Some(diag)))
                }
            }
        }

        fn refuse_custom_units(&mut self, correlation: CorrelationV1) -> Result<StepV1, ErrorV1> {
            self.last_request_id = correlation.request_id;
            self.phase = Phase::Closed;
            let error = ErrorV1::new(
                ErrorCodeV1::CustomUnitRouteExcluded,
                Some(correlation),
                FamilyFieldV1::UnitInput,
                MSG_CUSTOM_UNIT_EXCLUDED,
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

        fn complete_unit_selection(
            &mut self,
            correlation: CorrelationV1,
            target_unit: UnitV1,
        ) -> Result<StepV1, ErrorV1> {
            let unit_changed = target_unit != self.current_standard_unit;
            let effective_tol = self.effective_tolerance();
            let tolerance_changed = effective_tol != self.current_tolerance;

            if !unit_changed && !tolerance_changed {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Closed;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::NoChange {
                        reason: FamilyNoChangeV1::Unchanged {
                            unit: target_unit,
                            tolerance: self.current_tolerance,
                            message: format!(
                                "Model Units = {} (unchanged)",
                                target_unit.canonical_name()
                            ),
                        },
                    },
                });
            }

            if unit_changed && self.document_nonempty {
                let service_request_id = self.next_service_request_id;
                let next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(correlation),
                        FamilyFieldV1::ServiceReply,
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
                        kind: FamilyServiceKindV1::ResolveStandardConversion,
                    },
                    request: FamilyServiceRequestV1::ResolveStandardConversion {
                        from: self.current_standard_unit,
                        to: target_unit,
                    },
                };
                self.last_request_id = correlation.request_id;
                self.next_service_request_id = next_service_id;
                self.phase = Phase::AwaitConversion {
                    target_unit,
                    pending: request,
                };
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::AwaitService { request },
                });
            }

            // Either tolerance-only change (unit_changed == false) or unit change on
            // an empty document (document_nonempty == false): no conversion or scale
            // consent needed; emit settings-only Ready plan.
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                expected_operands: self.operands.clone(),
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::Units {
                    from: self.current_standard_unit,
                    to: target_unit,
                    absolute_tolerance: effective_tol,
                    scale_geometry: false,
                    conversion_factor: None,
                    consent: ScaleConsentRecordV1::NotNeeded,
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

        fn feed_conversion_reply(
            &mut self,
            event: EventV1,
            target_unit: UnitV1,
            pending: ServiceRequestV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let reply = match event.value {
                EventValueV1::Parsed(ParsedInputV1::Cancel) => {
                    self.last_request_id = event.correlation.request_id;
                    self.phase = Phase::Closed;
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    });
                }
                EventValueV1::Parsed(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::OutOfOrderRequest,
                        corr,
                        FamilyFieldV1::EventValue,
                        "session is awaiting ResolveStandardConversion service reply",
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
                    "service reply correlation does not match pending ResolveStandardConversion request",
                    false,
                ));
            }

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
                FamilyServiceResultV1::StandardConversion { factor } => {
                    if !factor.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::ConversionFactor,
                            "service conversion factor must be finite",
                            false,
                        ));
                    }
                    if factor <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            corr,
                            FamilyFieldV1::ConversionFactor,
                            "service conversion factor must be strictly positive",
                            false,
                        ));
                    }
                    if !conversion_factor_matches(self.current_standard_unit, target_unit, factor)?
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            corr,
                            FamilyFieldV1::ConversionFactor,
                            "service conversion factor does not match standard unit pair",
                            false,
                        ));
                    }
                    self.last_request_id = event.correlation.request_id;
                    self.phase = Phase::AwaitScaleConsent {
                        target_unit,
                        conversion_factor: factor,
                    };
                    Ok(self.scale_consent_await_step(event.correlation, target_unit, factor, None))
                }
            }
        }

        fn feed_scale_consent(
            &mut self,
            event: EventV1,
            target_unit: UnitV1,
            conversion_factor: f64,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let parsed = match event.value {
                EventValueV1::ServiceReply(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnexpectedService,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "unexpected service reply while awaiting scale consent",
                        false,
                    ));
                }
                EventValueV1::Parsed(parsed) => parsed,
            };

            enum ConsentChoice {
                Yes,
                No,
                EnterDefaultYes,
                Invalid,
            }

            let choice = match parsed {
                ParsedInputV1::Cancel => {
                    self.last_request_id = event.correlation.request_id;
                    self.phase = Phase::Closed;
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    });
                }
                ParsedInputV1::Family(FamilyEventV1::AbsoluteTolerance(tol)) => {
                    return self.apply_tolerance_option(
                        event.correlation,
                        tol,
                        Some((target_unit, conversion_factor)),
                    );
                }
                ParsedInputV1::Family(FamilyEventV1::StandardUnit(_))
                | ParsedInputV1::Family(FamilyEventV1::CustomUnits) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::OutOfOrderRequest,
                        corr,
                        FamilyFieldV1::UnitInput,
                        "target unit was already chosen; awaiting scale consent",
                        false,
                    ));
                }
                ParsedInputV1::Enter | ParsedInputV1::Family(FamilyEventV1::Enter) => {
                    ConsentChoice::EnterDefaultYes
                }
                ParsedInputV1::Family(FamilyEventV1::ScaleConsent(ScaleConsentV1::Yes)) => {
                    ConsentChoice::Yes
                }
                ParsedInputV1::Family(FamilyEventV1::ScaleConsent(ScaleConsentV1::No)) => {
                    ConsentChoice::No
                }
                ParsedInputV1::Text(raw) => {
                    let trimmed = strip_py(&raw);
                    if trimmed.is_empty() {
                        ConsentChoice::EnterDefaultYes
                    } else {
                        match parse_bool(trimmed) {
                            Some(true) => ConsentChoice::Yes,
                            Some(false) => ConsentChoice::No,
                            None => ConsentChoice::Invalid,
                        }
                    }
                }
                ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) | ParsedInputV1::Select(_) => {
                    ConsentChoice::Invalid
                }
            };

            let (scale_geometry, consent, emitted_factor) = match choice {
                ConsentChoice::Invalid => {
                    self.last_request_id = event.correlation.request_id;
                    let diag = ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::ScaleConsent,
                        MSG_INVALID_CONSENT,
                        true,
                    );
                    return Ok(self.scale_consent_await_step(
                        event.correlation,
                        target_unit,
                        conversion_factor,
                        Some(diag),
                    ));
                }
                ConsentChoice::Yes => (
                    true,
                    ScaleConsentRecordV1::Yes {
                        event_request_id: event.correlation.request_id,
                    },
                    Some(conversion_factor),
                ),
                ConsentChoice::EnterDefaultYes => (
                    true,
                    ScaleConsentRecordV1::EnterDefaultYes {
                        event_request_id: event.correlation.request_id,
                    },
                    Some(conversion_factor),
                ),
                ConsentChoice::No => (
                    false,
                    ScaleConsentRecordV1::No {
                        event_request_id: event.correlation.request_id,
                    },
                    None,
                ),
            };

            let absolute_tolerance = match (scale_geometry, self.staged_tolerance) {
                (_, Some(explicit)) => explicit,
                (true, None) => {
                    // MEASURED (`narwhal3d/model.py:1219`): scaling the model without
                    // an explicit tolerance override scales absolute tolerance by the
                    // same conversion factor so physical tolerance is preserved.
                    let scaled = self.current_tolerance * conversion_factor;
                    if !scaled.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::AbsoluteTolerance,
                            "scaled absolute_tolerance is non-finite",
                            false,
                        ));
                    }
                    if scaled <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidTolerance,
                            corr,
                            FamilyFieldV1::AbsoluteTolerance,
                            MSG_INVALID_TOLERANCE,
                            false,
                        ));
                    }
                    scaled
                }
                (false, None) => self.current_tolerance,
            };

            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: event.correlation,
                expected_operands: self.operands.clone(),
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::Units {
                    from: self.current_standard_unit,
                    to: target_unit,
                    absolute_tolerance,
                    scale_geometry,
                    conversion_factor: emitted_factor,
                    consent,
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

        fn apply_tolerance_option(
            &mut self,
            correlation: CorrelationV1,
            tolerance: f64,
            consent_state: Option<(UnitV1, f64)>,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
            if tolerance <= 0.0 {
                self.last_request_id = correlation.request_id;
                let diag = ErrorV1::new(
                    ErrorCodeV1::InvalidTolerance,
                    corr,
                    FamilyFieldV1::AbsoluteTolerance,
                    MSG_INVALID_TOLERANCE,
                    true,
                );
                return Ok(match consent_state {
                    None => self.unit_await_step(correlation, Some(diag)),
                    Some((target_unit, factor)) => {
                        self.scale_consent_await_step(correlation, target_unit, factor, Some(diag))
                    }
                });
            }
            self.staged_tolerance = Some(tolerance);
            self.last_request_id = correlation.request_id;
            Ok(match consent_state {
                None => self.unit_await_step(correlation, None),
                Some((target_unit, factor)) => {
                    self.scale_consent_await_step(correlation, target_unit, factor, None)
                }
            })
        }

        fn effective_tolerance(&self) -> f64 {
            self.staged_tolerance.unwrap_or(self.current_tolerance)
        }

        fn unit_await_step(
            &self,
            correlation: CorrelationV1,
            diagnostic: Option<ErrorV1>,
        ) -> StepV1 {
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::ModelUnits {
                        text: unit_prompt_text(self.current_standard_unit),
                        current_unit: self.current_standard_unit,
                        staged_tolerance: self.effective_tolerance(),
                    },
                    diagnostic,
                    actions: unit_prompt_actions(),
                },
            }
        }

        fn scale_consent_await_step(
            &self,
            correlation: CorrelationV1,
            target_unit: UnitV1,
            conversion_factor: f64,
            diagnostic: Option<ErrorV1>,
        ) -> StepV1 {
            let text = format!(
                "Model units change from {} to {}, scale model by {}? <Yes>:",
                self.current_standard_unit.canonical_name(),
                target_unit.canonical_name(),
                format_num_10g(conversion_factor)
            );
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::ScaleConsent {
                        text,
                        from: self.current_standard_unit,
                        to: target_unit,
                        conversion_factor,
                        staged_tolerance: self.effective_tolerance(),
                    },
                    diagnostic,
                    actions: vec![
                        ActionV1::AcceptScaleConsent,
                        ActionV1::DeclineScaleConsent,
                        ActionV1::EnterDefaultYes,
                        ActionV1::SetAbsoluteTolerance,
                        ActionV1::Cancel,
                    ],
                },
            }
        }

        /// Returns `true` once the session has reached a terminal outcome.
        pub fn is_closed(&self) -> bool {
            matches!(self.phase, Phase::Closed)
        }

        /// Session-local caller-supplied identifier.
        pub fn session_id(&self) -> u64 {
            self.session_id
        }

        /// Bound non-nil document identifier.
        pub fn document_id(&self) -> DocumentIdV1 {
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

        /// Effective staged tolerance (explicit override or initial document tolerance).
        pub fn staged_tolerance(&self) -> f64 {
            self.effective_tolerance()
        }

        /// Currently pending service request, if awaiting conversion resolution.
        pub fn pending_service_request(&self) -> Option<&ServiceRequestV1> {
            match &self.phase {
                Phase::AwaitConversion { pending, .. } => Some(pending),
                Phase::AwaitUnit | Phase::AwaitScaleConsent { .. } | Phase::Closed => None,
            }
        }
    }

    enum ParsedUnitText {
        KeepCurrent,
        Standard(UnitV1),
        CustomUnits,
    }

    fn parse_unit_text(raw: &str, corr: Option<CorrelationV1>) -> Result<ParsedUnitText, ErrorV1> {
        let trimmed = strip_py(raw);
        if trimmed.is_empty() {
            return Ok(ParsedUnitText::KeepCurrent);
        }
        let bytes = trimmed.as_bytes();
        let mut id: u32 = 0;
        let mut mask: u32 = 0;
        let mut raw_buf = vec![0u8; bytes.len().max(1)];
        let mut raw_len: usize = 0;
        // SAFETY: `bytes` is a valid UTF-8 slice within `MAX_TEXT_BYTES`; `raw_buf`
        // is a disjoint writable allocation of length >= `bytes.len()`.
        let status = unsafe {
            narwhal_pure_core_unit_ops_parse(
                bytes.as_ptr(),
                bytes.len(),
                &mut id,
                &mut mask,
                raw_buf.as_mut_ptr(),
                raw_buf.len(),
                &mut raw_len,
            )
        };
        if status == UNIT_OPS_OK {
            if id == CUSTOM_UNITS_ID {
                return Ok(ParsedUnitText::CustomUnits);
            }
            if let Some(unit) = UnitV1::from_unit_ops_id(id) {
                return Ok(ParsedUnitText::Standard(unit));
            }
        }
        let excerpt = bounded_excerpt(trimmed, 128);
        Err(ErrorV1::new(
            ErrorCodeV1::UnknownStandardUnit,
            corr,
            FamilyFieldV1::UnitInput,
            format!("Units: unknown or ambiguous standard unit {excerpt:?}"),
            true,
        ))
    }

    fn conversion_factor_matches(from: UnitV1, to: UnitV1, factor: f64) -> Result<bool, ErrorV1> {
        let expected = resolve_standard_conversion_factor(from, to)?;
        Ok((factor - expected).abs() <= expected * 1e-12)
    }

    fn bounded_excerpt(text: &str, max_bytes: usize) -> String {
        if text.len() <= max_bytes {
            return text.to_owned();
        }
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...", text.get(..end).unwrap_or(""))
    }

    /// Formats a positive finite number with 10 significant digits matching
    /// `narwhal3d/commands.py::_num` (`f"{v:.10g}"`).
    fn format_num_10g(value: f64) -> String {
        let v = if value == 0.0 { 0.0 } else { value };
        let abs = v.abs();
        if abs == 0.0 {
            return "0".to_owned();
        }
        let exp = abs.dlog10().floor() as i32;
        if !(-4..10).contains(&exp) {
            let formatted = format!("{v:.9e}");
            if let Some((mantissa, exponent)) = formatted.split_once('e') {
                let trimmed_mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
                let exp_val: i32 = exponent.parse().unwrap_or(0);
                return format!("{trimmed_mantissa}e{exp_val:+03}");
            }
            return formatted;
        }
        let decimals = (9 - exp).max(0) as usize;
        let formatted = format!("{v:.decimals$}");
        if formatted.contains('.') {
            formatted
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_owned()
        } else {
            formatted
        }
    }

    fn unit_prompt_text(current_unit: UnitV1) -> String {
        format!("Model units <{}>:", current_unit.canonical_name())
    }

    fn unit_prompt_actions() -> Vec<ActionV1> {
        vec![
            ActionV1::SetAbsoluteTolerance,
            ActionV1::EnterKeepUnit,
            ActionV1::Cancel,
        ]
    }

    fn build_units_descriptor(current_unit: UnitV1, tolerance: f64) -> Descriptor {
        Descriptor {
            name: "Units".to_owned(),
            steps: vec![(unit_prompt_text(current_unit), StepKind::Text)],
            variable_points: false,
            options: vec![OptionSpec {
                name: "AbsoluteTolerance".to_owned(),
                kind: OptionKind::NumberValue,
                default: Some(Value::Number(tolerance)),
            }],
            preselect_names: 0,
            cancel_on_empty_set: false,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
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
        if next > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!("total records {next} exceeds MAX_RECORDS ({MAX_RECORDS})"),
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
        if text.len() > MAX_TEXT_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!(
                    "text field length {} exceeds MAX_TEXT_BYTES ({MAX_TEXT_BYTES})",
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
        if next > MAX_PAYLOAD_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!(
                    "aggregate payload bytes {next} exceeds MAX_PAYLOAD_BYTES ({MAX_PAYLOAD_BYTES})"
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
                ParsedInputV1::Select(operands) => {
                    validate_operands(operands, &mut records, corr)?;
                }
                ParsedInputV1::Family(FamilyEventV1::AbsoluteTolerance(tol)) => {
                    if !tol.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::AbsoluteTolerance,
                            "AbsoluteTolerance must be finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::Family(
                    FamilyEventV1::StandardUnit(_)
                    | FamilyEventV1::CustomUnits
                    | FamilyEventV1::ScaleConsent(_)
                    | FamilyEventV1::Enter,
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
                    FamilyServiceResultV1::StandardConversion { factor } => {
                        if !factor.is_finite() {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                corr,
                                FamilyFieldV1::ConversionFactor,
                                "conversion factor must be finite",
                                false,
                            ));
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
