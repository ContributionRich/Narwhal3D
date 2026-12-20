//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `Dim` V1 session (#958).

use narwhal_pure_core::detmath::DetMath;
use std::f64::consts::FRAC_PI_4;

use narwhal_command_core::other_commands::dim::v1::*;
use narwhal_pure_core::dim_linear::{
    decode_document_table, encode_document_table, AnnotationStyle, AnnotationStyleTable,
    DimOrientation, DimPlane, ExactObjectSource, LinearDimension,
};
use narwhal_pure_core::unitformat::DisplayMode;

const SESSION: u64 = 958;
const DOCUMENT: [u8; 16] = [9; 16];
const REVISION: u64 = 3;

fn correlation_for(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn default_styles() -> AnnotationStyleTable {
    let mut table = AnnotationStyleTable::new();
    table
        .insert(AnnotationStyle {
            name: "Exact4".to_owned(),
            display_mode: DisplayMode::Decimal,
            precision: 4,
            text_height: 3.0,
            dim_scale: 1.0,
            arrow_size: 2.0,
            ext_offset: 0.5,
            ext_extension: 1.0,
            prefix: String::new(),
            suffix: " mm".to_owned(),
        })
        .expect("insert Exact4");
    table
}

fn input_with_cplane(cplane: CPlaneFrameV1, layer: &str) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, 1, REVISION),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: DimOperationV1::Dim,
            cplane,
            styles: default_styles(),
            options: DimOptionsV1 {
                annotation_style: "Default".to_owned(),
                layer_name: layer.to_owned(),
            },
        },
    }
}

struct Driver {
    session: Session,
    next_request: u64,
    revision: u64,
    session_id: u64,
}

impl Driver {
    fn new(cplane: CPlaneFrameV1, layer: &str) -> Self {
        let (session, step) =
            Session::begin(input_with_cplane(cplane, layer)).expect("valid begin");
        assert_eq!(step.schema_version, SCHEMA_VERSION);
        Self {
            session,
            next_request: 2,
            revision: REVISION,
            session_id: SESSION,
        }
    }

    fn correlation(&self) -> CorrelationV1 {
        correlation_for(self.session_id, self.next_request, self.revision)
    }

    fn try_feed(&mut self, parsed: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let event = EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: self.correlation(),
            value: EventValueV1::Parsed(parsed),
        };
        let res = self.session.feed(event);
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        self.try_feed(parsed).expect("accepted event")
    }

    fn reply(&mut self, reply: ServiceReplyV1) -> StepV1 {
        let event = EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: self.correlation(),
            value: EventValueV1::ServiceReply(reply),
        };
        let res = self.session.feed(event).expect("accepted reply");
        self.next_request += 1;
        res
    }
}

/// Minimal in-memory document + undo stack witness for command plan application.
#[derive(Default)]
struct TestDoc {
    styles: AnnotationStyleTable,
    dimensions: Vec<LinearDimension>,
    undo_stack: Vec<usize>,
    redo_stack: Vec<LinearDimension>,
}

impl TestDoc {
    fn new(styles: AnnotationStyleTable) -> Self {
        Self {
            styles,
            dimensions: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    fn apply_outcome(&mut self, outcome: &StepOutcomeV1) {
        if let StepOutcomeV1::Ready { plan } = outcome {
            assert_eq!(
                plan.history_intent,
                HistoryIntentV1::ExistingSingleRecordOnApply
            );
            let FamilyPlanV1::LinearDimension { dimension, .. } = &plan.family;
            self.dimensions.push(dimension.clone());
            self.undo_stack.push(1);
            self.redo_stack.clear();
        }
    }

    fn undo(&mut self) {
        if let Some(count) = self.undo_stack.pop() {
            for _ in 0..count {
                if let Some(dim) = self.dimensions.pop() {
                    self.redo_stack.push(dim);
                }
            }
        }
    }

    fn redo(&mut self) {
        if let Some(dim) = self.redo_stack.pop() {
            self.dimensions.push(dim);
            self.undo_stack.push(1);
        }
    }
}

fn unwrap_ready(step: &StepV1) -> LinearDimension {
    match &step.outcome {
        StepOutcomeV1::Ready { plan } => {
            plan.validate().expect("valid plan");
            let FamilyPlanV1::LinearDimension { dimension, .. } = &plan.family;
            dimension.clone()
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn world_top_above_gives_30_right_gives_40_and_undo_restores_census() {
    let mut doc = TestDoc::new(default_styles());
    assert_eq!(doc.dimensions.len(), 0);

    // Location above -> horizontal 30
    let mut d1 = Driver::new(CPlaneFrameV1::WORLD_TOP, "Layer 01");
    d1.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    assert_eq!(
        d1.session.prompt(),
        Some(FamilyPromptV1::SecondExtensionOrigin)
    );
    d1.feed(ParsedInputV1::Point([30.0, 40.0, 0.0]));
    assert_eq!(
        d1.session.prompt(),
        Some(FamilyPromptV1::DimensionLineLocation)
    );
    let step_h = d1.feed(ParsedInputV1::Point([15.0, 60.0, 0.0]));
    let dim_h = unwrap_ready(&step_h);
    assert_eq!(dim_h.orientation, DimOrientation::Horizontal);
    assert_eq!(dim_h.measured_value, 30.0);
    assert_eq!(dim_h.layer_name, "Layer 01");
    doc.apply_outcome(&step_h.outcome);
    assert_eq!(doc.dimensions.len(), 1);

    // Location right -> vertical 40
    let mut d2 = Driver::new(CPlaneFrameV1::WORLD_TOP, "Layer 01");
    d2.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    d2.feed(ParsedInputV1::Point([30.0, 40.0, 0.0]));
    let step_v = d2.feed(ParsedInputV1::Point([50.0, 20.0, 0.0]));
    let dim_v = unwrap_ready(&step_v);
    assert_eq!(dim_v.orientation, DimOrientation::Vertical);
    assert_eq!(dim_v.measured_value, 40.0);
    doc.apply_outcome(&step_v.outcome);
    assert_eq!(doc.dimensions.len(), 2);

    // Undo removes one dimension at a time and restores census
    doc.undo();
    assert_eq!(doc.dimensions.len(), 1);
    doc.undo();
    assert_eq!(doc.dimensions.len(), 0);
    doc.redo();
    assert_eq!(doc.dimensions.len(), 1);
    assert_eq!(doc.dimensions[0].measured_value, 30.0);
}

#[test]
fn object_line_skips_second_origin_and_measures_12_point_5() {
    // Direct exact object path
    let mut d = Driver::new(CPlaneFrameV1::WORLD_TOP, "Default");
    let step = d.feed(ParsedInputV1::Option(DimOptionV1::Object));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObject,
            ..
        }
    ));
    let op = OperandRefV1 {
        object_id: [42; 16],
        revision: 1,
        component: None,
    };
    let step2 = d.feed(ParsedInputV1::ExactObject {
        operand: Some(op.clone()),
        source: ExactObjectSource::Line {
            start: [0.0, 0.0, 0.0],
            end: [12.5, 0.0, 0.0],
        },
    });
    // Prompt 2 (SecondExtensionOrigin) was skipped -> straight to DimensionLineLocation.
    assert!(matches!(
        step2.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DimensionLineLocation,
            ..
        }
    ));
    let ready = d.feed(ParsedInputV1::Point([6.0, 4.0, 0.0]));
    let dim = unwrap_ready(&ready);
    assert_eq!(dim.orientation, DimOrientation::Horizontal);
    assert_eq!(dim.measured_value, 12.5);
    if let StepOutcomeV1::Ready { plan } = &ready.outcome {
        assert_eq!(plan.expected_operands, vec![op]);
    }

    // Service-resolved exact edge path (analytic master solid edge)
    let mut ds = Driver::new(CPlaneFrameV1::WORLD_TOP, "Default");
    ds.feed(ParsedInputV1::Text("Object".to_owned()));
    let edge_op = OperandRefV1 {
        object_id: [7; 16],
        revision: 2,
        component: Some(ComponentRefV1 {
            owner_id: [7; 16],
            kind: ComponentKindV1::Edge,
            occurrence: 0,
            revision: 2,
        }),
    };
    let req = match ds.feed(ParsedInputV1::Select(vec![edge_op])).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let step_loc = ds.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::ObjectEndpointsResolved {
            source: ExactObjectSource::Line {
                start: [0.0, 0.0, 0.0],
                end: [12.5, 0.0, 0.0],
            },
        },
    });
    assert!(matches!(
        step_loc.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DimensionLineLocation,
            ..
        }
    ));
    let ready_srv = ds.feed(ParsedInputV1::Point([5.0, -3.0, 0.0]));
    let dim_srv = unwrap_ready(&ready_srv);
    assert_eq!(dim_srv.measured_value, 12.5);
}

#[test]
fn display_mesh_proxy_is_refused() {
    let mut d = Driver::new(CPlaneFrameV1::WORLD_TOP, "Default");
    d.feed(ParsedInputV1::Option(DimOptionV1::Object));
    let step = d.feed(ParsedInputV1::ExactObject {
        operand: None,
        source: ExactObjectSource::DisplayMeshProxy,
    });
    match step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert_eq!(error.code, ErrorCodeV1::TessellationNotAllowed);
            assert!(!terminal);
        }
        other => panic!("expected Refused, got {other:?}"),
    }
    assert_eq!(d.session.prompt(), Some(FamilyPromptV1::SelectObject));
}

#[test]
fn rotated_cplane_45_measures_along_cplane_axes_and_round_trips() {
    let plane = DimPlane::rotated_z([0.0, 0.0, 0.0], FRAC_PI_4).expect("45 deg");
    let frame = CPlaneFrameV1 {
        origin: plane.origin,
        x_axis: plane.x_axis,
        y_axis: plane.y_axis,
        z_axis: plane.z_axis,
    };
    let mut d = Driver::new(frame, "Drafting");
    d.feed(ParsedInputV1::Option(DimOptionV1::AnnotationStyle(Some(
        "Exact4".to_owned(),
    ))));
    assert_eq!(d.session.active_style_name(), "Exact4");

    d.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    // AnnotationStyle persists across prompts
    assert_eq!(d.session.active_style_name(), "Exact4");
    d.feed(ParsedInputV1::Point([10.0, 0.0, 0.0]));
    let loc_above = plane.unproject([3.5, 5.0, 0.0]).expect("loc");
    let step = d.feed(ParsedInputV1::Point(loc_above));
    let dim = unwrap_ready(&step);

    let expected = 10.0 * FRAC_PI_4.dcos();
    let rel_err = (dim.measured_value - expected).abs() / expected;
    assert!(rel_err <= 1e-9, "rel_err={rel_err}");
    assert_eq!(dim.formatted_text().expect("fmt"), "7.0711 mm");

    // Save + reopen round-trip
    let mut doc = TestDoc::new(default_styles());
    doc.apply_outcome(&step.outcome);
    let saved = encode_document_table(&doc.styles, &doc.dimensions).expect("encode");
    let (reopened_styles, reopened_dims) = decode_document_table(&saved).expect("decode");
    assert_eq!(reopened_styles, doc.styles);
    assert_eq!(reopened_dims.len(), 1);
    assert_eq!(reopened_dims[0], dim);
    assert_eq!(reopened_dims[0].style.name, "Exact4");
    assert_eq!(
        reopened_dims[0].measured_value.to_bits(),
        dim.measured_value.to_bits()
    );
}

#[test]
fn cancel_at_location_prompt_and_any_prompt_leaves_document_unchanged() {
    let mut doc = TestDoc::new(default_styles());

    // Cancel at DimensionLineLocation
    let mut d_loc = Driver::new(CPlaneFrameV1::WORLD_TOP, "Default");
    d_loc.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    d_loc.feed(ParsedInputV1::Point([30.0, 40.0, 0.0]));
    assert_eq!(
        d_loc.session.prompt(),
        Some(FamilyPromptV1::DimensionLineLocation)
    );
    let cancelled = d_loc.feed(ParsedInputV1::Cancel);
    assert_eq!(cancelled.outcome, StepOutcomeV1::Cancelled);
    assert!(d_loc.session.is_closed());
    doc.apply_outcome(&cancelled.outcome);
    assert_eq!(doc.dimensions.len(), 0);
    assert_eq!(doc.undo_stack.len(), 0);

    // Cancel at FirstExtensionOrigin, SecondExtensionOrigin, SelectObject, AnnotationStyleName
    let mut d1 = Driver::new(CPlaneFrameV1::WORLD_TOP, "Default");
    assert_eq!(
        d1.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    );

    let mut d2 = Driver::new(CPlaneFrameV1::WORLD_TOP, "Default");
    d2.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    assert_eq!(
        d2.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    );

    let mut d_obj = Driver::new(CPlaneFrameV1::WORLD_TOP, "Default");
    d_obj.feed(ParsedInputV1::Option(DimOptionV1::Object));
    assert_eq!(
        d_obj.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    );

    let mut d_style = Driver::new(CPlaneFrameV1::WORLD_TOP, "Default");
    d_style.feed(ParsedInputV1::Text("AnnotationStyle".to_owned()));
    assert_eq!(
        d_style.session.prompt(),
        Some(FamilyPromptV1::AnnotationStyleName)
    );
    assert_eq!(
        d_style.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    );
}

#[test]
fn annotation_style_interactive_prompt_persists_and_unknown_reprompts() {
    let mut d = Driver::new(CPlaneFrameV1::WORLD_TOP, "Default");
    d.feed(ParsedInputV1::Point([1.0, 2.0, 0.0]));
    assert_eq!(
        d.session.prompt(),
        Some(FamilyPromptV1::SecondExtensionOrigin)
    );

    // Enter interactive AnnotationStyle prompt
    d.feed(ParsedInputV1::Text("AnnotationStyle".to_owned()));
    assert_eq!(
        d.session.prompt(),
        Some(FamilyPromptV1::AnnotationStyleName)
    );

    // Unknown style reprompts at AnnotationStyleName without changing active style
    let err_step = d.feed(ParsedInputV1::Text("NoSuchStyle".to_owned()));
    match err_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::AnnotationStyleName);
            assert_eq!(err.code, ErrorCodeV1::UnknownStyle);
            assert!(err.retryable);
        }
        other => panic!("expected retryable diagnostic, got {other:?}"),
    }
    assert_eq!(d.session.active_style_name(), "Default");

    // Valid style returns to SecondExtensionOrigin and persists
    let ok_step = d.feed(ParsedInputV1::Text("Exact4".to_owned()));
    assert!(matches!(
        ok_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SecondExtensionOrigin,
            diagnostic: None,
            ..
        }
    ));
    assert_eq!(d.session.active_style_name(), "Exact4");

    d.feed(ParsedInputV1::Point([11.0, 2.0, 0.0]));
    assert_eq!(d.session.active_style_name(), "Exact4");
    let ready = d.feed(ParsedInputV1::Point([6.0, 8.0, 0.0]));
    let dim = unwrap_ready(&ready);
    assert_eq!(dim.style.name, "Exact4");
    assert_eq!(dim.measured_value, 10.0);
    assert_eq!(dim.formatted_text().expect("fmt"), "10.0000 mm");
}

#[test]
fn nonfinite_and_correlation_errors_leave_session_unchanged() {
    let mut d = Driver::new(CPlaneFrameV1::WORLD_TOP, "Default");
    let err = d
        .try_feed(ParsedInputV1::Point([f64::NAN, 0.0, 0.0]))
        .expect_err("nonfinite rejected");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    err.validate().expect("error record is valid");

    // Request id 0 error omits invalid correlation so ErrorV1::validate succeeds
    let zero_req = d
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: correlation_for(SESSION, 0, REVISION),
            value: EventValueV1::Parsed(ParsedInputV1::Cancel),
        })
        .expect_err("zero request id rejected");
    assert_eq!(zero_req.code, ErrorCodeV1::InvalidIdentity);
    assert!(zero_req.correlation.is_none());
    zero_req.validate().expect("zero-req error validates");

    // Max-length unknown style name diagnostic stays within MAX_TEXT_BYTES
    let huge_name = "s".repeat(MAX_TEXT_BYTES);
    let style_step = d.feed(ParsedInputV1::Option(DimOptionV1::AnnotationStyle(Some(
        huge_name,
    ))));
    if let StepOutcomeV1::AwaitInput {
        diagnostic: Some(diag),
        ..
    } = style_step.outcome
    {
        diag.validate().expect("bounded unknown-style diagnostic");
    } else {
        panic!("expected retryable diagnostic for unknown style");
    }

    // Watermark did not advance on errors, and valid point works
    let ok = d.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    assert!(matches!(
        ok.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SecondExtensionOrigin,
            ..
        }
    ));
    d.feed(ParsedInputV1::Point([10.0, 0.0, 0.0]));
    let ready = d.feed(ParsedInputV1::Point([5.0, 5.0, 0.0]));
    if let StepOutcomeV1::Ready { mut plan } = ready.outcome {
        plan.validate().expect("valid plan");
        plan.consume_ids.push([1; 16]);
        assert!(plan.validate().is_err(), "non-empty consume_ids rejected");
    } else {
        panic!("expected Ready plan");
    }
}
