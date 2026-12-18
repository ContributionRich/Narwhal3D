//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline Hydrostatics V1 session (#980).
//!
//! Exercises the `command_core` session state machine end-to-end with exact
//! `narwhal_pure_core::hydrostatics` evaluation: 10x4x2 box, symmetric half-box,
//! half-submerged r=1 rational sphere, option persistence, and cancellation at
//! every prompt.

use narwhal_command_core::other_commands::hydrostatics::v1::*;
use std::f64::consts::{FRAC_1_SQRT_2, PI};

const SESSION: u64 = 980;
const DOCUMENT: [u8; 16] = [0x42; 16];
const REVISION: u64 = 3;

fn obj_id(tag: u8) -> ObjectIdV1 {
    [tag; 16]
}

fn operand(tag: u8) -> OperandRefV1 {
    OperandRefV1 {
        object_id: obj_id(tag),
        revision: 1,
        component: None,
    }
}

fn correlation_for(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn begin_input(
    operands: Vec<OperandRefV1>,
    options: HydrostaticsOptionsV1,
    revision: u64,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, 1, revision),
        operands,
        frame: Some(CPlaneFrameV1::WORLD_TOP),
        family: FamilyInputV1 {
            operation: HydrostaticsOperationV1::Hydrostatics,
            options,
        },
    }
}

fn event(correlation: CorrelationV1, parsed: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation,
        value: EventValueV1::Parsed(parsed),
    }
}

fn reply_event(correlation: CorrelationV1, reply: ServiceReplyV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation,
        value: EventValueV1::ServiceReply(reply),
    }
}

struct Driver {
    session: Session,
    next_request: u64,
    revision: u64,
}

impl Driver {
    fn new(operands: Vec<OperandRefV1>, options: HydrostaticsOptionsV1) -> (Self, StepV1) {
        let (session, step) =
            Session::begin(begin_input(operands, options, REVISION)).expect("valid begin");
        (
            Self {
                session,
                next_request: 2,
                revision: REVISION,
            },
            step,
        )
    }

    fn correlation(&self) -> CorrelationV1 {
        correlation_for(SESSION, self.next_request, self.revision)
    }

    fn try_feed(&mut self, parsed: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(event(self.correlation(), parsed));
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        self.try_feed(parsed).expect("accepted event")
    }

    fn reply(&mut self, reply: ServiceReplyV1) -> StepV1 {
        let res = self
            .session
            .feed(reply_event(self.correlation(), reply))
            .expect("accepted reply");
        self.next_request += 1;
        res
    }
}

fn bilinear_quad(p00: Point3, p10: Point3, p01: Point3, p11: Point3) -> NurbsSurfaceInputV1 {
    let mut cvs = Vec::with_capacity(12);
    cvs.extend_from_slice(&p00);
    cvs.extend_from_slice(&p01);
    cvs.extend_from_slice(&p10);
    cvs.extend_from_slice(&p11);
    NurbsSurfaceInputV1 {
        rational: false,
        order: [2, 2],
        count: [2, 2],
        knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
        cvs,
        orientation_reversed: false,
    }
}

fn box_faces(
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
    z0: f64,
    z1: f64,
    include_y0: bool,
) -> Vec<NurbsSurfaceInputV1> {
    let mut faces = vec![
        bilinear_quad([x0, y0, z0], [x0, y1, z0], [x1, y0, z0], [x1, y1, z0]),
        bilinear_quad([x0, y0, z1], [x1, y0, z1], [x0, y1, z1], [x1, y1, z1]),
        bilinear_quad([x0, y1, z0], [x0, y1, z1], [x1, y1, z0], [x1, y1, z1]),
        bilinear_quad([x0, y0, z0], [x0, y0, z1], [x0, y1, z0], [x0, y1, z1]),
        bilinear_quad([x1, y0, z0], [x1, y1, z0], [x1, y0, z1], [x1, y1, z1]),
    ];
    if include_y0 {
        faces.push(bilinear_quad(
            [x0, y0, z0],
            [x1, y0, z0],
            [x0, y0, z1],
            [x1, y0, z1],
        ));
    }
    faces
}

fn rational_sphere(origin: Point3, r: f64) -> NurbsSurfaceInputV1 {
    let s = FRAC_1_SQRT_2;
    let circle: [(f64, f64, f64); 9] = [
        (1.0, 0.0, 1.0),
        (1.0, 1.0, s),
        (0.0, 1.0, 1.0),
        (-1.0, 1.0, s),
        (-1.0, 0.0, 1.0),
        (-1.0, -1.0, s),
        (0.0, -1.0, 1.0),
        (1.0, -1.0, s),
        (1.0, 0.0, 1.0),
    ];
    let meridian: [(f64, f64, f64); 5] = [
        (0.0, -1.0, 1.0),
        (1.0, -1.0, s),
        (1.0, 0.0, 1.0),
        (1.0, 1.0, s),
        (0.0, 1.0, 1.0),
    ];
    let mut cvs = Vec::with_capacity(9 * 5 * 4);
    for &(cx, cy, wu) in &circle {
        for &(mr, mz, wv) in &meridian {
            let w = wu * wv;
            let x = origin[0] + r * mr * cx;
            let y = origin[1] + r * mr * cy;
            let z = origin[2] + r * mz;
            cvs.extend_from_slice(&[x * w, y * w, z * w, w]);
        }
    }
    NurbsSurfaceInputV1 {
        rational: true,
        order: [3, 3],
        count: [9, 5],
        knots: [
            vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
            vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0],
        ],
        cvs,
        orientation_reversed: false,
    }
}

fn hull_reply(
    req: &ServiceRequestV1,
    op: OperandRefV1,
    kind: GeometryKindV1,
    faces: Vec<NurbsSurfaceInputV1>,
) -> ServiceReplyV1 {
    ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::HullSurfacesResolved {
            hulls: vec![HullOperandSurfaceV1 {
                operand: op,
                geometry_ref: ExactRefV1 {
                    token: b"occt-hull-1".to_vec(),
                    geometry_kind: kind,
                    authority: ExactAuthorityV1::OcctMasterWithRecipe,
                    recipe_valid: true,
                },
                faces,
                has_interior_trims: false,
            }],
        },
    }
}

#[test]
fn end_to_end_box_10x4x2_and_report() {
    let (mut drv, begin_step) = Driver::new(Vec::new(), HydrostaticsOptionsV1::default());
    match begin_step.outcome {
        StepOutcomeV1::AwaitInput { prompt, .. } => {
            assert_eq!(prompt, FamilyPromptV1::SelectSurfaces);
            assert_eq!(prompt.text(), PROMPT_SELECT_SURFACES);
        }
        other => panic!("unexpected begin outcome: {other:?}"),
    }

    // Adjust WaterLineElevation = 1.0 via interactive option prompt
    let s1 = drv.feed(ParsedInputV1::Text("WaterLineElevation".to_owned()));
    match s1.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, actions, ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::WaterLineElevation);
            assert_eq!(actions, vec![ActionV1::SetWaterLineElevation]);
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
    let s2 = drv.feed(ParsedInputV1::Scalar(1.0));
    match s2.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, options, ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::SelectSurfaces);
            assert_eq!(options.waterline_elevation, 1.0);
        }
        other => panic!("unexpected outcome: {other:?}"),
    }

    let op = operand(1);
    let svc_step = drv.feed(ParsedInputV1::Select(vec![op]));
    let req = match svc_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };

    let faces = box_faces(0.0, 10.0, 0.0, 4.0, 0.0, 2.0, true);
    let done = drv.reply(hull_reply(&req, op, GeometryKindV1::Polysurface, faces));
    assert!(drv.session.is_closed());
    match done.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
            assert!(plan.consume_ids.is_empty());
            assert_eq!(plan.expected_operands, vec![op]);
            let FamilyPlanV1::Hydrostatics {
                options,
                result,
                report,
            } = plan.family;
            assert_eq!(options.waterline_elevation, 1.0);
            assert!((result.displacement - 40.0).abs() < 1e-12);
            assert!((result.waterplane_area - 40.0).abs() < 1e-12);
            assert!((result.wetted_surface_area - 68.0).abs() < 1e-12);
            assert!((result.waterline_length - 10.0).abs() < 1e-12);
            assert!((result.waterline_beam - 4.0).abs() < 1e-12);
            assert!(report.contains("Volume Displacement: 40.000000"));
            assert!(report.contains("Wetted Surface Area: 68.000000"));
            assert!(report.contains("Waterplane Area: 40.000000"));
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn end_to_end_half_box_symmetric_doubles_and_persists_options() {
    let (mut drv, _) = Driver::new(Vec::new(), HydrostaticsOptionsV1::default());
    drv.feed(ParsedInputV1::SetWaterLineElevation(1.0));
    drv.feed(ParsedInputV1::SetSymmetric(true));
    drv.feed(ParsedInputV1::SetLongitude(LongitudeAxisV1::X));

    // Options persist in session state
    assert_eq!(
        drv.session.options(),
        HydrostaticsOptionsV1 {
            waterline_elevation: 1.0,
            symmetric: true,
            longitude: LongitudeAxisV1::X,
        }
    );

    let op = operand(2);
    let req = match drv.feed(ParsedInputV1::Select(vec![op])).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let half_faces = box_faces(0.0, 10.0, 0.0, 2.0, 0.0, 2.0, false);
    let done = drv.reply(hull_reply(
        &req,
        op,
        GeometryKindV1::Polysurface,
        half_faces,
    ));
    match done.outcome {
        StepOutcomeV1::Ready { plan } => {
            let FamilyPlanV1::Hydrostatics { result, .. } = plan.family;
            assert!((result.displacement - 40.0).abs() < 1e-12);
            assert!((result.waterplane_area - 40.0).abs() < 1e-12);
            assert!((result.wetted_surface_area - 68.0).abs() < 1e-12);
            assert!((result.waterline_beam - 4.0).abs() < 1e-12);
            assert!(result.center_of_buoyancy.unwrap()[1].abs() < 1e-12);
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn end_to_end_rational_sphere_preselected_and_option_carryover() {
    let persisted = HydrostaticsOptionsV1 {
        waterline_elevation: 0.0,
        symmetric: false,
        longitude: LongitudeAxisV1::Y,
    };
    let op = operand(3);
    let (mut drv, begin_step) = Driver::new(vec![op], persisted);
    match begin_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, options, ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::ConfirmPreselected);
            assert_eq!(options, persisted);
        }
        other => panic!("unexpected begin outcome: {other:?}"),
    }

    // Switch Longitude via text option to X, then Enter to confirm preselection
    drv.feed(ParsedInputV1::Text("Longitude=X".to_owned()));
    let req = match drv.feed(ParsedInputV1::Enter).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let done = drv.reply(hull_reply(
        &req,
        op,
        GeometryKindV1::Surface,
        vec![rational_sphere([0.0, 0.0, 0.0], 1.0)],
    ));
    match done.outcome {
        StepOutcomeV1::Ready { plan } => {
            let FamilyPlanV1::Hydrostatics { result, .. } = plan.family;
            assert!((result.displacement - (2.0 * PI / 3.0)).abs() <= 1e-9);
            assert!((result.wetted_surface_area - (2.0 * PI)).abs() <= 1e-9);
            assert!((result.waterplane_area - PI).abs() <= 1e-9);
            assert!((result.center_of_buoyancy.unwrap()[2] - (-3.0 / 8.0)).abs() <= 1e-9);
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn cancel_at_every_prompt_leaves_document_unchanged_and_persists_options() {
    // 1. Cancel at SelectSurfaces
    let (mut drv1, _) = Driver::new(Vec::new(), HydrostaticsOptionsV1::default());
    drv1.feed(ParsedInputV1::SetWaterLineElevation(2.5));
    drv1.feed(ParsedInputV1::SetSymmetric(true));
    let cancel1 = drv1.feed(ParsedInputV1::Cancel);
    assert!(matches!(cancel1.outcome, StepOutcomeV1::Cancelled));
    assert!(drv1.session.is_closed());
    assert_eq!(drv1.session.options().waterline_elevation, 2.5);
    assert!(drv1.session.options().symmetric);

    // 2. Cancel at ConfirmPreselected
    let (mut drv2, _) = Driver::new(vec![operand(4)], drv1.session.options());
    let cancel2 = drv2.feed(ParsedInputV1::Cancel);
    assert!(matches!(cancel2.outcome, StepOutcomeV1::Cancelled));
    assert!(drv2.session.is_closed());
    assert_eq!(drv2.session.options().waterline_elevation, 2.5);

    // 3. Cancel at WaterLineElevation prompt
    let (mut drv3, _) = Driver::new(Vec::new(), HydrostaticsOptionsV1::default());
    drv3.feed(ParsedInputV1::Text("WaterLineElevation".to_owned()));
    assert_eq!(
        drv3.session.prompt(),
        Some(FamilyPromptV1::WaterLineElevation)
    );
    let cancel3 = drv3.feed(ParsedInputV1::Cancel);
    assert!(matches!(cancel3.outcome, StepOutcomeV1::Cancelled));
    assert!(drv3.session.is_closed());

    // 4. Cancel at Longitude prompt
    let (mut drv4, _) = Driver::new(Vec::new(), HydrostaticsOptionsV1::default());
    drv4.feed(ParsedInputV1::Text("Longitude".to_owned()));
    assert_eq!(drv4.session.prompt(), Some(FamilyPromptV1::Longitude));
    let cancel4 = drv4.feed(ParsedInputV1::Cancel);
    assert!(matches!(cancel4.outcome, StepOutcomeV1::Cancelled));
    assert!(drv4.session.is_closed());

    // 5. Cancel while AwaitService
    let (mut drv5, _) = Driver::new(Vec::new(), HydrostaticsOptionsV1::default());
    drv5.feed(ParsedInputV1::Select(vec![operand(5)]));
    assert!(drv5.session.pending_service().is_some());
    let cancel5 = drv5.feed(ParsedInputV1::Cancel);
    assert!(matches!(cancel5.outcome, StepOutcomeV1::Cancelled));
    assert!(drv5.session.is_closed());
    assert!(drv5.session.pending_service().is_none());
}

#[test]
fn rejects_curves_nonfinite_options_and_correlation_errors() {
    let (mut drv, _) = Driver::new(Vec::new(), HydrostaticsOptionsV1::default());

    // Non-finite elevation does not advance request watermark
    let err = drv
        .try_feed(ParsedInputV1::SetWaterLineElevation(f64::NAN))
        .expect_err("nan rejected");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);

    // Retry with valid request_id succeeds
    drv.feed(ParsedInputV1::SetWaterLineElevation(0.0));

    // Empty selection retries at prompt
    let retry = drv.feed(ParsedInputV1::Select(Vec::new()));
    match retry.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => assert_eq!(err.code, ErrorCodeV1::EmptySelection),
        other => panic!("expected retry diagnostic, got {other:?}"),
    }

    // Curve operand refused at service reply
    let op = operand(6);
    let req = match drv.feed(ParsedInputV1::Select(vec![op])).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let refused = drv.reply(hull_reply(
        &req,
        op,
        GeometryKindV1::Curve,
        box_faces(0.0, 1.0, 0.0, 1.0, 0.0, 1.0, true),
    ));
    match refused.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert_eq!(error.code, ErrorCodeV1::UnsupportedGeometryKind);
            assert!(terminal);
        }
        other => panic!("expected terminal refusal, got {other:?}"),
    }
}

#[test]
fn refuses_trimmed_faces_and_rejects_nonfinite_plan_fields() {
    let (mut drv, _) = Driver::new(Vec::new(), HydrostaticsOptionsV1::default());
    let op = operand(7);
    let req = match drv.feed(ParsedInputV1::Select(vec![op])).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let mut reply = hull_reply(
        &req,
        op,
        GeometryKindV1::Polysurface,
        box_faces(0.0, 1.0, 0.0, 1.0, 0.0, 1.0, true),
    );
    if let FamilyServiceResultV1::HullSurfacesResolved { hulls } = &mut reply.result {
        hulls[0].has_interior_trims = true;
    }
    let refused = drv.reply(reply);
    match refused.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);
            assert!(terminal);
        }
        other => panic!("expected refusal for trimmed faces, got {other:?}"),
    }

    // PlanV1::validate rejects NaN in optional center_of_buoyancy and error bounds
    let (mut drv2, _) = Driver::new(Vec::new(), HydrostaticsOptionsV1::default());
    drv2.feed(ParsedInputV1::SetWaterLineElevation(0.5));
    let req2 = match drv2.feed(ParsedInputV1::Select(vec![op])).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let done = drv2.reply(hull_reply(
        &req2,
        op,
        GeometryKindV1::Polysurface,
        box_faces(0.0, 1.0, 0.0, 1.0, 0.0, 1.0, true),
    ));
    let mut bad_plan = match done.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    let FamilyPlanV1::Hydrostatics { result, .. } = &mut bad_plan.family;
    result.center_of_buoyancy = Some([0.5, f64::NAN, 0.25]);
    assert_eq!(
        bad_plan.validate().unwrap_err().code,
        ErrorCodeV1::NonFinite
    );
}
