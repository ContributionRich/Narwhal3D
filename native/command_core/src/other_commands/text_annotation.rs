//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline V1 command-state and planning session for `Text` and scriptable
//! `-Text` annotations (Issue `#964`).
//!
//! This module is an offline Rust library contract under
//! `other_commands::text_annotation::v1`. It does not register a production
//! `CommandId` in `catalog.rs`, add C ABI exports, or touch Python files.
//!
//! # State machine
//!
//! `Session::begin` validates the initial snapshot (CPlane, unit system,
//! persisted options) and asks for multi-line text (`FamilyPromptV1::TextContent`).
//! Option updates (`Style`, `HeightOverride`, `HeightSpec`, `Font`, `Mask`,
//! `Frame`) are accepted at any live prompt, persist across cancellation in
//! `Session::persisted_options`, and never mutate any document.
//! Once text is accepted, `Session::feed` prompts for the active-CPlane
//! insertion point (`FamilyPromptV1::Location`), then validates and emits
//! `StepOutcomeV1::Ready` with a single-undo-transaction `PlanV1` containing
//! a structured [`TextAnnotation`] entity (never exploded curves).

pub mod v1 {
    use std::fmt;

    pub use narwhal_pure_core::text_annotation::{
        parse_height_in_model_units, parse_scriptable_text, resolve_font, split_lines, Bounds2D,
        CPlaneFrame, DxfTextEntityRecord, ExportRepresentationKind, FontResolution, MaskColor,
        PdfTextEntityRecord, TextAnnotation, TextAnnotationError, TextAnnotationSpec, TextFrame,
        TextLayout, TextMask, TextStyle, PACKAGED_DEFAULT_FONT, PACKAGED_FONTS,
    };

    /// Only schema version accepted or emitted by this V1 contract.
    pub const SCHEMA_VERSION: u32 = 1;
    /// Maximum total records across operand/diagnostic lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// Maximum planned output instances per plan.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// Maximum bytes in a single UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// Maximum aggregate payload bytes.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    const DOC_WIRE_HEADER: &str = "NARWHAL_TEXT_DOC_V1";
    const DOC_WIRE_FOOTER: &str = "END_TEXT_DOC_V1";
    const DOC_ENTRY_SEP: &str = "---TEXT_ENTITY---";

    /// World-space 3D point in model units.
    pub type Point3 = [f64; 3];
    /// Stable 16-byte object identity (non-nil).
    pub type ObjectIdV1 = [u8; 16];

    /// Sub-object kind on an operand reference.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Typed sub-object reference.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Typed object operand reference.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Active construction-plane frame.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    impl CPlaneFrameV1 {
        /// Default World Top construction plane.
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

        /// Convert to the pure-core `CPlaneFrame`.
        pub fn to_pure_frame(self) -> CPlaneFrame {
            CPlaneFrame {
                origin: self.origin,
                x_axis: self.x_axis,
                y_axis: self.y_axis,
                z_axis: self.z_axis,
            }
        }
    }

    /// Session-local correlation header.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Typed error codes for the Text annotation command family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ErrorCodeV1 {
        UnsupportedVersion,
        InvalidIdentity,
        StaleRevision,
        DuplicateRequest,
        OutOfOrderRequest,
        NonFinite,
        LimitExceeded,
        UnsupportedRoute,
        AlreadyComplete,
        InvalidText,
        InvalidHeight,
        InvalidMargin,
        InvalidPlane,
        InvalidStyle,
        InvalidFont,
        InvalidUnit,
        InvalidEscape,
        MalformedWireData,
    }

    /// Field discriminator for structured errors.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        RequestId,
        DocumentRevision,
        CPlane,
        Operand,
        Text,
        Location,
        Style,
        Height,
        Font,
        Mask,
        Frame,
        ModelUnit,
        Option,
        Selection,
        Plan,
        ConsumeIds,
        Family,
    }

    /// Structured, bounded error.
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

    impl fmt::Display for ErrorV1 {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{:?} ({:?}): {}", self.code, self.field, self.diagnostic)
        }
    }

    /// Interactive dialog/panel flow (`Text`) vs scriptable command-line flow (`-Text`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TextCommandModeV1 {
        Interactive,
        Scriptable,
    }

    /// Persistent options for the `Text` / `-Text` command family.
    #[derive(Clone, Debug, PartialEq)]
    pub struct TextOptionsV1 {
        pub style: TextStyle,
        pub height_override: Option<f64>,
        pub font: String,
        pub mask: TextMask,
        pub frame: TextFrame,
        pub model_unit: String,
        pub available_fonts: Vec<String>,
    }

    impl Default for TextOptionsV1 {
        fn default() -> Self {
            Self {
                style: TextStyle::default(),
                height_override: None,
                font: PACKAGED_DEFAULT_FONT.to_owned(),
                mask: TextMask::default(),
                frame: TextFrame::None,
                model_unit: "Millimeters".to_owned(),
                available_fonts: Vec::new(),
            }
        }
    }

    /// Family-specific initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub mode: TextCommandModeV1,
        pub cplane: CPlaneFrameV1,
        pub options: TextOptionsV1,
    }

    /// Complete initial snapshot validated before a session begins.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Option update accepted at any live prompt and persisted across cancel.
    #[derive(Clone, Debug, PartialEq)]
    pub enum TextOptionChangeV1 {
        Style(TextStyle),
        HeightOverride(Option<f64>),
        HeightSpec(String),
        Font(String),
        Mask(TextMask),
        Frame(TextFrame),
    }

    /// Parsed user input fed into [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Text(String),
        ScriptableText(String),
        Point(Point3),
        Location(Point3),
        Scalar(f64),
        Select(Vec<OperandRefV1>),
        SetOption(TextOptionChangeV1),
        DialogSubmit { text: String, location: Point3 },
    }

    /// Event payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
    }

    /// One versioned event fed to [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Available UI actions at a prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        EnterText,
        PickLocation,
        EditOptions,
        Cancel,
    }

    /// Active command prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        TextContent,
        Location,
    }

    impl FamilyPromptV1 {
        /// Prompt label shown to the user.
        pub fn text(self) -> &'static str {
            match self {
                Self::TextContent => "Text:",
                Self::Location => "Text location:",
            }
        }
    }

    /// History intent of a committed plan. Text creation uses one Undo record.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Producer kind guaranteeing exact structured text representation.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TextProducerV1 {
        StructuredTextEntity,
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        CreateTextAnnotation {
            annotation: TextAnnotation,
            diagnostics: Vec<String>,
            producer: TextProducerV1,
        },
    }

    /// Immutable, versioned command plan emitted on commit.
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
        /// Validate all structural, identity, and family invariants on the plan.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    "Text: unsupported plan schema version",
                    false,
                ));
            }
            validate_identity(&self.correlation)?;
            if !self.expected_operands.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Operand,
                    "Text: plan must not carry object operands",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "Text: plan must not consume existing objects",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Plan,
                    "Text: plan must commit in a single undo transaction",
                    false,
                ));
            }
            let FamilyPlanV1::CreateTextAnnotation {
                annotation,
                diagnostics,
                producer,
            } = &self.family;
            if *producer != TextProducerV1::StructuredTextEntity
                || !annotation.is_structured_text_entity()
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Plan,
                    "Text: annotation must remain a structured text entity",
                    false,
                ));
            }
            if diagnostics.len() > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "Text: diagnostics exceed record limit",
                    false,
                ));
            }
            let spec = TextAnnotationSpec {
                raw_text: annotation.raw_text.clone(),
                style: annotation.style.clone(),
                height_override: annotation.height_override,
                requested_font: annotation.font_resolution.requested_font.clone(),
                mask: annotation.mask,
                frame: annotation.frame,
                cplane: annotation.cplane,
                location: annotation.location,
                model_unit: annotation.model_unit.clone(),
            };
            let rebuilt =
                TextAnnotation::build(spec, &[annotation.font_resolution.resolved_font.as_str()])
                    .map_err(|err| map_pure_error(err, corr))?;
            if !annotation.cap_height.is_finite()
                || rebuilt.lines != annotation.lines
                || (rebuilt.cap_height - annotation.cap_height).abs() > 1e-12
                || rebuilt.layout != annotation.layout
                || rebuilt.cplane != annotation.cplane
                || rebuilt.location != annotation.location
                || rebuilt.mask != annotation.mask
                || rebuilt.frame != annotation.frame
                || rebuilt.style != annotation.style
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Plan,
                    "Text: plan layout is inconsistent with annotation parameters",
                    false,
                ));
            }
            Ok(())
        }
    }

    /// Typed outcome of a `begin` or `feed` step.
    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)]
    pub enum StepOutcomeV1 {
        AwaitInput {
            prompt: FamilyPromptV1,
            diagnostic: Option<ErrorV1>,
            notice: Option<String>,
            actions: Vec<ActionV1>,
        },
        Ready {
            plan: PlanV1,
        },
        Refused {
            error: ErrorV1,
            terminal: bool,
        },
        Cancelled,
    }

    /// Reply step for one event.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        TextContent,
        Location,
        Closed,
    }

    /// Independent V1 session for creating a text annotation in the active CPlane.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        mode: TextCommandModeV1,
        cplane: CPlaneFrameV1,
        options: TextOptionsV1,
        text_content: Option<String>,
        stage: StageV1,
    }

    impl Session {
        /// Validate initial snapshot and start at the text prompt.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                mode: input.family.mode,
                cplane: input.family.cplane,
                options: input.family.options,
                text_content: None,
                stage: StageV1::TextContent,
            };
            let notice = session.font_fallback_notice()?;
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::TextContent,
                    diagnostic: None,
                    notice,
                    actions: actions_for_prompt(FamilyPromptV1::TextContent),
                },
            };
            Ok((session, step))
        }

        /// Active prompt if the session is still open.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::TextContent => Some(FamilyPromptV1::TextContent),
                StageV1::Location => Some(FamilyPromptV1::Location),
                StageV1::Closed => None,
            }
        }

        /// True once committed or cancelled.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// Current persisted option state (survives cancel so subsequent runs inherit it).
        pub fn persisted_options(&self) -> &TextOptionsV1 {
            &self.options
        }

        /// Consume the session and return the persisted option state.
        pub fn into_persisted_options(self) -> TextOptionsV1 {
            self.options
        }

        /// Current command mode.
        pub fn mode(&self) -> TextCommandModeV1 {
            self.mode
        }

        /// Last accepted correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Feed one event. On `Err`, session state and request watermark are unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "Text: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "Text: unsupported event schema version",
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
            };
            match &outcome {
                StepOutcomeV1::Ready { .. }
                | StepOutcomeV1::Cancelled
                | StepOutcomeV1::Refused { terminal: true, .. } => {
                    next.stage = StageV1::Closed;
                }
                StepOutcomeV1::AwaitInput { .. }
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
            diagnostic: impl Into<String>,
        ) -> StepOutcomeV1 {
            let prompt = self.prompt().unwrap_or(FamilyPromptV1::TextContent);
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
                notice: None,
                actions: actions_for_prompt(prompt),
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
                    "Text: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "Text: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Text: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Text: the request was already accepted",
                ));
            }
            if self
                .correlation
                .request_id
                .checked_add(1)
                .is_none_or(|expected| expected != correlation.request_id)
            {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Text: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn font_fallback_notice(&self) -> Result<Option<String>, ErrorV1> {
            let avail: Vec<&str> = self
                .options
                .available_fonts
                .iter()
                .map(String::as_str)
                .collect();
            let res = resolve_font(&self.options.font, &avail)
                .map_err(|err| map_pure_error(err, Some(self.correlation)))?;
            Ok(res.diagnostic)
        }

        fn apply_option(&mut self, change: TextOptionChangeV1) -> Result<StepOutcomeV1, ErrorV1> {
            let mut notice: Option<String> = None;
            match change {
                TextOptionChangeV1::Style(style) => {
                    if let Err(err) = style.validate() {
                        return Ok(self.retry_from_pure(err));
                    }
                    self.options.style = style;
                }
                TextOptionChangeV1::HeightOverride(maybe_h) => {
                    if let Some(h) = maybe_h {
                        if !h.is_finite() {
                            return Err(self.error(
                                ErrorCodeV1::NonFinite,
                                Some(self.correlation),
                                FamilyFieldV1::Height,
                                "Text: height override is not finite",
                            ));
                        }
                        if h <= 0.0 {
                            return Ok(self.retry(
                                ErrorCodeV1::InvalidHeight,
                                FamilyFieldV1::Height,
                                "Text: height override must be positive",
                            ));
                        }
                    }
                    self.options.height_override = maybe_h;
                }
                TextOptionChangeV1::HeightSpec(spec) => {
                    match parse_height_in_model_units(&spec, &self.options.model_unit) {
                        Ok(h) => self.options.height_override = Some(h),
                        Err(err) => return Ok(self.retry_from_pure(err)),
                    }
                }
                TextOptionChangeV1::Font(font) => {
                    let avail: Vec<&str> = self
                        .options
                        .available_fonts
                        .iter()
                        .map(String::as_str)
                        .collect();
                    match resolve_font(&font, &avail) {
                        Ok(res) => {
                            self.options.font = font;
                            notice = res.diagnostic;
                        }
                        Err(err) => return Ok(self.retry_from_pure(err)),
                    }
                }
                TextOptionChangeV1::Mask(mask) => {
                    if let Err(err) = mask.validate() {
                        return Ok(self.retry_from_pure(err));
                    }
                    self.options.mask = mask;
                }
                TextOptionChangeV1::Frame(frame) => {
                    self.options.frame = frame;
                }
            }
            let prompt = self.prompt().unwrap_or(FamilyPromptV1::TextContent);
            Ok(StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: None,
                notice,
                actions: actions_for_prompt(prompt),
            })
        }

        fn retry_from_pure(&self, err: TextAnnotationError) -> StepOutcomeV1 {
            let mapped = map_pure_error(err, Some(self.correlation));
            self.retry(mapped.code, mapped.field, mapped.diagnostic)
        }

        fn accept_text(
            &mut self,
            raw: &str,
            force_scriptable: bool,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage != StageV1::TextContent {
                return Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Text,
                    "Text: text content was already provided; pick the location point",
                ));
            }
            let decoded = if force_scriptable || self.mode == TextCommandModeV1::Scriptable {
                match parse_scriptable_text(raw) {
                    Ok(t) => t,
                    Err(err) => return Ok(self.retry_from_pure(err)),
                }
            } else {
                raw.to_owned()
            };
            if let Err(err) = split_lines(&decoded) {
                return Ok(self.retry_from_pure(err));
            }
            self.text_content = Some(decoded);
            self.stage = StageV1::Location;
            Ok(StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::Location,
                diagnostic: None,
                notice: self.font_fallback_notice()?,
                actions: actions_for_prompt(FamilyPromptV1::Location),
            })
        }

        fn build_plan(&self, raw_text: String, location: Point3) -> Result<PlanV1, ErrorV1> {
            if !location.iter().all(|v| v.is_finite()) {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::Location,
                    "Text: the location point is not finite",
                ));
            }
            let avail: Vec<&str> = self
                .options
                .available_fonts
                .iter()
                .map(String::as_str)
                .collect();
            let spec = TextAnnotationSpec {
                raw_text,
                style: self.options.style.clone(),
                height_override: self.options.height_override,
                requested_font: self.options.font.clone(),
                mask: self.options.mask,
                frame: self.options.frame,
                cplane: self.cplane.to_pure_frame(),
                location,
                model_unit: self.options.model_unit.clone(),
            };
            let annotation = TextAnnotation::build(spec, &avail)
                .map_err(|err| map_pure_error(err, Some(self.correlation)))?;
            let mut diagnostics = Vec::new();
            if let Some(diag) = &annotation.font_resolution.diagnostic {
                diagnostics.push(diag.clone());
            }
            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation: self.correlation,
                expected_operands: Vec::new(),
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::CreateTextAnnotation {
                    annotation,
                    diagnostics,
                    producer: TextProducerV1::StructuredTextEntity,
                },
            };
            plan.validate()?;
            Ok(plan)
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            match input {
                ParsedInputV1::Enter | ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::SetOption(change) => self.apply_option(change),
                ParsedInputV1::Text(raw) => self.accept_text(&raw, false),
                ParsedInputV1::ScriptableText(raw) => self.accept_text(&raw, true),
                ParsedInputV1::Point(point) | ParsedInputV1::Location(point) => {
                    if !point.iter().all(|v| v.is_finite()) {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::Location,
                            "Text: the location point is not finite",
                        ));
                    }
                    if self.stage != StageV1::Location {
                        return Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Location,
                            "Text: enter text content before picking a location point",
                        ));
                    }
                    let Some(raw_text) = self.text_content.clone() else {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidText,
                            FamilyFieldV1::Text,
                            "Text: text content is missing",
                        ));
                    };
                    let plan = self.build_plan(raw_text, point)?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
                ParsedInputV1::DialogSubmit { text, location } => {
                    if !location.iter().all(|v| v.is_finite()) {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::Location,
                            "Text: the location point is not finite",
                        ));
                    }
                    if self.mode == TextCommandModeV1::Scriptable {
                        return Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Option,
                            "Text: dialog submit is only valid in interactive mode",
                        ));
                    }
                    if let Err(err) = split_lines(&text) {
                        return Ok(self.retry_from_pure(err));
                    }
                    let plan = self.build_plan(text, location)?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
                ParsedInputV1::Scalar(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Option,
                    "Text: a bare number is not valid at this prompt",
                )),
                ParsedInputV1::Select(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "Text: there is no object selection step",
                )),
            }
        }
    }

    /// Clean-room offline document state for verifying single-transaction Undo/Redo
    /// and deterministic Save/Reopen round-trip without host pointers.
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct OfflineTextDocumentV1 {
        annotations: Vec<TextAnnotation>,
        undo_count: usize,
        redo_stack: Vec<TextAnnotation>,
    }

    impl OfflineTextDocumentV1 {
        /// Create an empty offline annotation document.
        pub fn new() -> Self {
            Self::default()
        }

        /// Current committed text annotations in the document.
        pub fn annotations(&self) -> &[TextAnnotation] {
            &self.annotations
        }

        /// Number of undo transactions recorded.
        pub fn undo_depth(&self) -> usize {
            self.undo_count
        }

        /// Number of redo transactions available.
        pub fn redo_depth(&self) -> usize {
            self.redo_stack.len()
        }

        /// Apply a validated [`PlanV1`] as one atomic Undo transaction.
        pub fn apply_plan(&mut self, plan: &PlanV1) -> Result<(), ErrorV1> {
            plan.validate()?;
            let FamilyPlanV1::CreateTextAnnotation { annotation, .. } = &plan.family;
            self.undo_count = self.undo_count.saturating_add(1);
            self.redo_stack.clear();
            self.annotations.push(annotation.clone());
            Ok(())
        }

        /// Undo the latest transaction, returning `true` when state changed.
        pub fn undo(&mut self) -> bool {
            if self.undo_count == 0 {
                return false;
            }
            let Some(removed) = self.annotations.pop() else {
                return false;
            };
            self.undo_count -= 1;
            self.redo_stack.push(removed);
            true
        }

        /// Redo the latest undone transaction, returning `true` when state changed.
        pub fn redo(&mut self) -> bool {
            let Some(restored) = self.redo_stack.pop() else {
                return false;
            };
            self.undo_count = self.undo_count.saturating_add(1);
            self.annotations.push(restored);
            true
        }

        /// Serialize all committed text annotations deterministically for save/reopen.
        pub fn save_wire(&self) -> Result<String, ErrorV1> {
            let mut out = String::new();
            out.push_str(DOC_WIRE_HEADER);
            out.push('\n');
            for (idx, ann) in self.annotations.iter().enumerate() {
                if idx > 0 {
                    out.push_str(DOC_ENTRY_SEP);
                    out.push('\n');
                }
                let wire = ann
                    .to_wire_string()
                    .map_err(|err| map_pure_error(err, None))?;
                out.push_str(&wire);
            }
            out.push_str(DOC_WIRE_FOOTER);
            out.push('\n');
            Ok(out)
        }

        /// Reopen an [`OfflineTextDocumentV1`] from a saved wire snapshot.
        pub fn load_wire(wire: &str) -> Result<Self, ErrorV1> {
            let Some(after_header) = wire.strip_prefix(&format!("{DOC_WIRE_HEADER}\n")) else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::MalformedWireData,
                    None,
                    FamilyFieldV1::Plan,
                    "Text: missing document wire header",
                    false,
                ));
            };
            let Some(body) = after_header.strip_suffix(&format!("{DOC_WIRE_FOOTER}\n")) else {
                return Err(ErrorV1::new(
                    ErrorCodeV1::MalformedWireData,
                    None,
                    FamilyFieldV1::Plan,
                    "Text: missing document wire footer",
                    false,
                ));
            };
            if body.is_empty() {
                return Ok(Self::new());
            }
            let mut annotations = Vec::new();
            let mut current = String::new();
            for line in body.lines() {
                if line == DOC_ENTRY_SEP {
                    let ann = TextAnnotation::from_wire_string(&current)
                        .map_err(|err| map_pure_error(err, None))?;
                    annotations.push(ann);
                    current.clear();
                } else {
                    current.push_str(line);
                    current.push('\n');
                }
            }
            let ann = TextAnnotation::from_wire_string(&current)
                .map_err(|err| map_pure_error(err, None))?;
            annotations.push(ann);
            Ok(Self {
                annotations,
                undo_count: 0,
                redo_stack: Vec::new(),
            })
        }
    }

    fn actions_for_prompt(prompt: FamilyPromptV1) -> Vec<ActionV1> {
        match prompt {
            FamilyPromptV1::TextContent => {
                vec![ActionV1::EnterText, ActionV1::EditOptions, ActionV1::Cancel]
            }
            FamilyPromptV1::Location => vec![
                ActionV1::PickLocation,
                ActionV1::EditOptions,
                ActionV1::Cancel,
            ],
        }
    }

    fn validate_identity(correlation: &CorrelationV1) -> Result<(), ErrorV1> {
        if correlation.session_id == 0
            || correlation.request_id == 0
            || correlation.document_id == [0; 16]
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(*correlation),
                FamilyFieldV1::Correlation,
                "Text: the correlation identity is nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operand(operand: &OperandRefV1) -> Result<(), ErrorV1> {
        if operand.object_id == [0; 16] {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                None,
                FamilyFieldV1::Operand,
                "Text: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "Text: a component owner identity is nil",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_input(input: &InputV1) -> Result<(), ErrorV1> {
        let corr = Some(input.correlation);
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                corr,
                FamilyFieldV1::SchemaVersion,
                "Text: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                corr,
                FamilyFieldV1::RequestId,
                "Text: begin uses request 1",
                false,
            ));
        }
        if input.operands.len() > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                FamilyFieldV1::Operand,
                "Text: operands exceed record limit",
                false,
            ));
        }
        for operand in &input.operands {
            validate_operand(operand)?;
        }
        if !input.operands.is_empty() {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                corr,
                FamilyFieldV1::Operand,
                "Text: pre-selected operands are not supported",
                false,
            ));
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    corr,
                    FamilyFieldV1::CPlane,
                    "Text: input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::CPlane,
                    "Text: input frame disagrees with family cplane",
                    false,
                ));
            }
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                corr,
                FamilyFieldV1::CPlane,
                "Text: construction plane is not finite",
                false,
            ));
        }
        input
            .family
            .cplane
            .to_pure_frame()
            .validated()
            .map_err(|err| map_pure_error(err, corr))?;

        let opts = &input.family.options;
        opts.style
            .validate()
            .map_err(|err| map_pure_error(err, corr))?;
        opts.mask
            .validate()
            .map_err(|err| map_pure_error(err, corr))?;
        if let Some(h) = opts.height_override {
            if !h.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    corr,
                    FamilyFieldV1::Height,
                    "Text: height override is not finite",
                    false,
                ));
            }
            if h <= 0.0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidHeight,
                    corr,
                    FamilyFieldV1::Height,
                    "Text: height override must be positive",
                    false,
                ));
            }
        }
        let avail: Vec<&str> = opts.available_fonts.iter().map(String::as_str).collect();
        let _ = resolve_font(&opts.font, &avail).map_err(|err| map_pure_error(err, corr))?;
        let _ = parse_height_in_model_units("1", &opts.model_unit)
            .map_err(|err| map_pure_error(err, corr))?;
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let corr = Some(event.correlation);
        let EventValueV1::Parsed(parsed) = &event.value;
        match parsed {
            ParsedInputV1::Text(t) | ParsedInputV1::ScriptableText(t) => {
                if t.len() > MAX_TEXT_BYTES * 2 + 64 {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Text,
                        "Text: text payload exceeds limit",
                        false,
                    ));
                }
            }
            ParsedInputV1::Point(p) | ParsedInputV1::Location(p) => {
                if !p.iter().all(|v| v.is_finite()) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Location,
                        "Text: location point is not finite",
                        false,
                    ));
                }
            }
            ParsedInputV1::Scalar(v) => {
                if !v.is_finite() {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Option,
                        "Text: scalar value is not finite",
                        false,
                    ));
                }
            }
            ParsedInputV1::Select(operands) => {
                if operands.len() > MAX_RECORDS {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Selection,
                        "Text: selection exceeds record limit",
                        false,
                    ));
                }
                for operand in operands {
                    validate_operand(operand)?;
                }
            }
            ParsedInputV1::SetOption(change) => match change {
                TextOptionChangeV1::HeightOverride(Some(v)) if !v.is_finite() => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Height,
                        "Text: height override is not finite",
                        false,
                    ));
                }
                TextOptionChangeV1::Mask(mask) if !mask.margin.is_finite() => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Mask,
                        "Text: mask margin is not finite",
                        false,
                    ));
                }
                TextOptionChangeV1::HeightSpec(s) | TextOptionChangeV1::Font(s)
                    if s.len() > MAX_TEXT_BYTES =>
                {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Option,
                        "Text: option text exceeds limit",
                        false,
                    ));
                }
                _ => {}
            },
            ParsedInputV1::DialogSubmit { text, location } => {
                if text.len() > MAX_TEXT_BYTES {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Text,
                        "Text: dialog text exceeds limit",
                        false,
                    ));
                }
                if !location.iter().all(|v| v.is_finite()) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Location,
                        "Text: dialog location is not finite",
                        false,
                    ));
                }
            }
            ParsedInputV1::Enter | ParsedInputV1::Cancel => {}
        }
        Ok(())
    }

    fn map_pure_error(err: TextAnnotationError, corr: Option<CorrelationV1>) -> ErrorV1 {
        let diag = err.to_string();
        match err {
            TextAnnotationError::UnsupportedVersion { .. } => ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                corr,
                FamilyFieldV1::SchemaVersion,
                diag,
                false,
            ),
            TextAnnotationError::NonFinite { field } => {
                let mapped_field = match field {
                    "cplane" => FamilyFieldV1::CPlane,
                    "location" => FamilyFieldV1::Location,
                    "mask.margin" => FamilyFieldV1::Mask,
                    "style.line_spacing_factor" => FamilyFieldV1::Style,
                    _ => FamilyFieldV1::Height,
                };
                ErrorV1::new(ErrorCodeV1::NonFinite, corr, mapped_field, diag, false)
            }
            TextAnnotationError::InvalidHeight { .. } => ErrorV1::new(
                ErrorCodeV1::InvalidHeight,
                corr,
                FamilyFieldV1::Height,
                diag,
                false,
            ),
            TextAnnotationError::InvalidMargin { .. } => ErrorV1::new(
                ErrorCodeV1::InvalidMargin,
                corr,
                FamilyFieldV1::Mask,
                diag,
                false,
            ),
            TextAnnotationError::InvalidLineSpacing { .. }
            | TextAnnotationError::InvalidStyleName => ErrorV1::new(
                ErrorCodeV1::InvalidStyle,
                corr,
                FamilyFieldV1::Style,
                diag,
                false,
            ),
            TextAnnotationError::InvalidFontName => ErrorV1::new(
                ErrorCodeV1::InvalidFont,
                corr,
                FamilyFieldV1::Font,
                diag,
                false,
            ),
            TextAnnotationError::EmptyText => ErrorV1::new(
                ErrorCodeV1::InvalidText,
                corr,
                FamilyFieldV1::Text,
                diag,
                false,
            ),
            TextAnnotationError::TextTooLong { .. } | TextAnnotationError::TooManyLines { .. } => {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Text,
                    diag,
                    false,
                )
            }
            TextAnnotationError::InvalidPlane { .. } => ErrorV1::new(
                ErrorCodeV1::InvalidPlane,
                corr,
                FamilyFieldV1::CPlane,
                diag,
                false,
            ),
            TextAnnotationError::InvalidUnit { .. } => ErrorV1::new(
                ErrorCodeV1::InvalidUnit,
                corr,
                FamilyFieldV1::ModelUnit,
                diag,
                false,
            ),
            TextAnnotationError::InvalidEscape { .. }
            | TextAnnotationError::UnterminatedQuote
            | TextAnnotationError::TrailingBackslash => ErrorV1::new(
                ErrorCodeV1::InvalidEscape,
                corr,
                FamilyFieldV1::Text,
                diag,
                false,
            ),
            TextAnnotationError::MalformedWireData { .. } => ErrorV1::new(
                ErrorCodeV1::MalformedWireData,
                corr,
                FamilyFieldV1::Plan,
                diag,
                false,
            ),
        }
    }
}
