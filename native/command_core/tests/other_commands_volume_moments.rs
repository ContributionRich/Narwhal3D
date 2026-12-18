//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `VolumeMoments` V1 session (Issue #983).

use narwhal_command_core::other_commands::volume_moments::v1::*;
use narwhal_pure_core::volume_moments::{nurbs_solid_volume_moments, NurbsFaceInput};
use std::f64::consts::{FRAC_1_SQRT_2, PI};

const SESSION: u64 = 77;
const DOCUMENT: [u8; 16] = [23; 16];
const REVISION: u64 = 12;

fn id(tag: u8) -> ObjectIdV1 {
    let mut out = [0u8; 16];
    out[0] = tag;
    out[15] = tag;
    out
}

fn corr(request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id: SESSION,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn base_input(solids: Vec<SolidFactV1>, options: VolumeMomentsOptionsV1) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(1, REVISION),
        operands: solids.iter().map(|s| s.operand.clone()).collect(),
        frame: None,
        family: FamilyInputV1 {
            operation: VolumeMomentsOperationV1::VolumeMoments,
            cplane: CPlaneFrameV1::WORLD_TOP,
            model_unit: "Millimeters".to_owned(),
            options,
            solids,
        },
    }
}

struct Driver {
    session: Session,
    next_request: u64,
    revision: u64,
}

impl Driver {
    fn start(solids: Vec<SolidFactV1>, options: VolumeMomentsOptionsV1) -> (Self, StepV1) {
        let (session, step) = Session::begin(base_input(solids, options)).expect("valid begin");
        (
            Self {
                session,
                next_request: 2,
                revision: REVISION,
            },
            step,
        )
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        let ev = EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(self.next_request, self.revision),
            value: EventValueV1::Parsed(parsed),
        };
        let step = self.session.feed(ev).expect("accepted event");
        self.next_request += 1;
        step
    }

    fn try_feed_raw(&mut self, ev: EventV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(ev);
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }

    fn reply(&mut self, reply: ServiceReplyV1) -> StepV1 {
        let ev = EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(self.next_request, self.revision),
            value: EventValueV1::ServiceReply(reply),
        };
        let step = self.session.feed(ev).expect("accepted reply");
        self.next_request += 1;
        step
    }
}

fn bilinear_quad(p00: Point3, p10: Point3, p01: Point3, p11: Point3) -> NurbsFaceSpecV1 {
    let mut cvs = Vec::with_capacity(12);
    cvs.extend_from_slice(&p00);
    cvs.extend_from_slice(&p01);
    cvs.extend_from_slice(&p10);
    cvs.extend_from_slice(&p11);
    NurbsFaceSpecV1 {
        rational: false,
        order: [2, 2],
        count: [2, 2],
        knots_u: vec![0.0, 1.0],
        knots_v: vec![0.0, 1.0],
        cvs,
        orientation_reversed: false,
    }
}

fn box_solid(tag: u8, name: &str, min: Point3, max: Point3) -> SolidFactV1 {
    let [x0, y0, z0] = min;
    let [x1, y1, z1] = max;
    let faces = vec![
        bilinear_quad([x0, y0, z0], [x0, y1, z0], [x1, y0, z0], [x1, y1, z0]),
        bilinear_quad([x0, y0, z1], [x1, y0, z1], [x0, y1, z1], [x1, y1, z1]),
        bilinear_quad([x0, y0, z0], [x1, y0, z0], [x0, y0, z1], [x1, y0, z1]),
        bilinear_quad([x0, y1, z0], [x0, y1, z1], [x1, y1, z0], [x1, y1, z1]),
        bilinear_quad([x0, y0, z0], [x0, y0, z1], [x0, y1, z0], [x0, y1, z1]),
        bilinear_quad([x1, y0, z0], [x1, y1, z0], [x1, y0, z1], [x1, y1, z1]),
    ];
    SolidFactV1 {
        operand: OperandRefV1 {
            object_id: id(tag),
            revision: 1,
            component: None,
        },
        name: name.to_owned(),
        kind: SolidKindV1::ClosedPolysurface,
        geometry: SolidGeometryV1::NurbsFaces(faces),
    }
}

fn sphere_solid(tag: u8, name: &str, origin: Point3, r: f64) -> SolidFactV1 {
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
    let face = NurbsFaceSpecV1 {
        rational: true,
        order: [3, 3],
        count: [9, 5],
        knots_u: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
        knots_v: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0],
        cvs,
        orientation_reversed: false,
    };
    SolidFactV1 {
        operand: OperandRefV1 {
            object_id: id(tag),
            revision: 1,
            component: None,
        },
        name: name.to_owned(),
        kind: SolidKindV1::ClosedSurface,
        geometry: SolidGeometryV1::NurbsFaces(vec![face]),
    }
}

fn cylinder_solid(tag: u8, name: &str, r: f64, h: f64) -> SolidFactV1 {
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
    let mut wall_cvs = Vec::with_capacity(9 * 2 * 4);
    let mut bot_cvs = Vec::with_capacity(9 * 2 * 4);
    let mut top_cvs = Vec::with_capacity(9 * 2 * 4);
    for &(cx, cy, w) in &circle {
        let x = r * cx;
        let y = r * cy;
        wall_cvs.extend_from_slice(&[x * w, y * w, 0.0, w]);
        wall_cvs.extend_from_slice(&[x * w, y * w, h * w, w]);
        bot_cvs.extend_from_slice(&[0.0, 0.0, 0.0, w]);
        bot_cvs.extend_from_slice(&[x * w, y * w, 0.0, w]);
        top_cvs.extend_from_slice(&[0.0, 0.0, h * w, w]);
        top_cvs.extend_from_slice(&[x * w, y * w, h * w, w]);
    }
    let ku = vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
    let kv = vec![0.0, 1.0];
    SolidFactV1 {
        operand: OperandRefV1 {
            object_id: id(tag),
            revision: 1,
            component: None,
        },
        name: name.to_owned(),
        kind: SolidKindV1::ClosedPolysurface,
        geometry: SolidGeometryV1::NurbsFaces(vec![
            NurbsFaceSpecV1 {
                rational: true,
                order: [3, 2],
                count: [9, 2],
                knots_u: ku.clone(),
                knots_v: kv.clone(),
                cvs: wall_cvs,
                orientation_reversed: false,
            },
            NurbsFaceSpecV1 {
                rational: true,
                order: [3, 2],
                count: [9, 2],
                knots_u: ku.clone(),
                knots_v: kv.clone(),
                cvs: bot_cvs,
                orientation_reversed: false,
            },
            NurbsFaceSpecV1 {
                rational: true,
                order: [3, 2],
                count: [9, 2],
                knots_u: ku,
                knots_v: kv,
                cvs: top_cvs,
                orientation_reversed: true,
            },
        ]),
    }
}

fn mesh_box_solid(tag: u8, name: &str, min: Point3, max: Point3) -> SolidFactV1 {
    let [x0, y0, z0] = min;
    let [x1, y1, z1] = max;
    let vertices = vec![
        x0, y0, z0, x1, y0, z0, x1, y1, z0, x0, y1, z0, x0, y0, z1, x1, y0, z1, x1, y1, z1, x0, y1,
        z1,
    ];
    let triangles = vec![
        0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7, 0, 1, 5, 0, 5, 4, 2, 3, 7, 2, 7, 6, 0, 4, 7, 0, 7, 3,
        1, 2, 6, 1, 6, 5,
    ];
    SolidFactV1 {
        operand: OperandRefV1 {
            object_id: id(tag),
            revision: 1,
            component: None,
        },
        name: name.to_owned(),
        kind: SolidKindV1::ClosedMesh,
        geometry: SolidGeometryV1::Mesh {
            vertices,
            triangles,
        },
    }
}

fn extract_ready(step: StepV1) -> PlanV1 {
    match step.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
            assert!(plan.consume_ids.is_empty());
            plan
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn box_sphere_and_cylinder_acceptance_via_session() {
    // 1. Box 2 x 3 x 5
    let box1 = box_solid(1, "Box2x3x5", [0.0, 0.0, 0.0], [2.0, 3.0, 5.0]);
    let (drv, step) = Driver::start(vec![box1], VolumeMomentsOptionsV1::default());
    assert!(drv.session.is_closed());
    let plan = extract_ready(step);
    let FamilyPlanV1::VolumeMoments { report, .. } = plan.family;
    let r = report.raw_result;
    let m = 30.0;
    assert!((r.volume - m).abs() <= 1e-9);
    assert!((r.centroid_moments[0] - m * (9.0 + 25.0) / 12.0).abs() <= 1e-9);
    assert!((r.centroid_moments[1] - m * (4.0 + 25.0) / 12.0).abs() <= 1e-9);
    assert!((r.centroid_moments[2] - m * (4.0 + 9.0) / 12.0).abs() <= 1e-9);
    assert!(report.report_text.contains("Volume Moments"));
    assert!(report.report_text.contains("Box2x3x5"));

    // 2. Sphere r=3
    let sph = sphere_solid(2, "SphereR3", [0.0, 0.0, 0.0], 3.0);
    let (_, step) = Driver::start(vec![sph], VolumeMomentsOptionsV1::default());
    let FamilyPlanV1::VolumeMoments { report, .. } = extract_ready(step).family;
    let ms = (4.0 / 3.0) * PI * 27.0;
    assert!((report.raw_result.volume - ms).abs() <= 1e-9);
    assert!((report.raw_result.centroid_moments[0] - 0.4 * ms * 9.0).abs() <= 1e-9);

    // 3. Cylinder r=2, h=6
    let cyl = cylinder_solid(3, "Cyl2x6", 2.0, 6.0);
    let (_, step) = Driver::start(vec![cyl], VolumeMomentsOptionsV1::default());
    let FamilyPlanV1::VolumeMoments { report, .. } = extract_ready(step).family;
    let mc = PI * 4.0 * 6.0;
    assert!((report.raw_result.volume - mc).abs() <= 1e-9);
    assert!((report.raw_result.centroid_moments[0] - mc * (12.0 + 36.0) / 12.0).abs() <= 1e-9);
    assert!((report.raw_result.centroid_moments[2] - 0.5 * mc * 4.0).abs() <= 1e-9);
}

#[test]
fn open_objects_refused_by_name_while_options_and_valid_selection_persist() {
    let (mut drv, begin_step) = Driver::start(Vec::new(), VolumeMomentsOptionsV1::default());
    assert_eq!(drv.session.prompt(), Some(FamilyPromptV1::SelectSolids));
    assert!(matches!(
        begin_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectSolids,
            diagnostic: None,
            ..
        }
    ));

    // Set persistent options: Units=Meters, ShowErrors=No
    let opt_step = drv.feed(ParsedInputV1::Text("Units=Meters".into()));
    assert!(matches!(opt_step.outcome, StepOutcomeV1::AwaitInput { .. }));
    let opt_step2 = drv.feed(ParsedInputV1::Option(VolumeMomentsOptionV1::ShowErrors(
        false,
    )));
    assert!(matches!(
        opt_step2.outcome,
        StepOutcomeV1::AwaitInput { .. }
    ));
    assert_eq!(drv.session.options().units, ReportUnitsV1::Meters);
    assert!(!drv.session.options().show_errors);

    // Incrementally add a valid closed box.
    let box1 = box_solid(1, "BoxA", [0.0, 0.0, 0.0], [1000.0, 1000.0, 1000.0]);
    let add1 = drv.feed(ParsedInputV1::AddSolids(vec![box1]));
    assert!(matches!(
        add1.outcome,
        StepOutcomeV1::AwaitInput {
            selected_count: 1,
            ..
        }
    ));

    // Try adding an open polysurface (flagged OpenPolysurface) -> refused by name!
    let open_flagged = SolidFactV1 {
        operand: OperandRefV1 {
            object_id: id(2),
            revision: 1,
            component: None,
        },
        name: "OpenShell_Alpha".to_owned(),
        kind: SolidKindV1::OpenPolysurface,
        geometry: SolidGeometryV1::None,
    };
    let bad1 = drv.feed(ParsedInputV1::AddSolids(vec![open_flagged]));
    match &bad1.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            options,
            selected_count,
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::OpenObjectRefused);
            assert!(err.retryable);
            assert!(err.diagnostic.contains("OpenShell_Alpha"));
            assert_eq!(options.units, ReportUnitsV1::Meters);
            assert!(!options.show_errors);
            assert_eq!(*selected_count, 1);
        }
        other => panic!("expected retryable AwaitInput, got {other:?}"),
    }

    // Also try a mesh falsely tagged ClosedMesh whose geometry has a missing triangle -> refused by name!
    let mut open_mesh = mesh_box_solid(
        3,
        "LeakyMesh_Beta",
        [0.0, 0.0, 0.0],
        [1000.0, 1000.0, 1000.0],
    );
    if let SolidGeometryV1::Mesh { triangles, .. } = &mut open_mesh.geometry {
        triangles.truncate(33);
    }
    let bad2 = drv.feed(ParsedInputV1::AddSolids(vec![open_mesh]));
    match &bad2.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::OpenObjectRefused);
            assert!(err.diagnostic.contains("LeakyMesh_Beta"));
        }
        other => panic!("expected retryable AwaitInput, got {other:?}"),
    }

    // Add a second closed mesh box at [2000, 0, 0]..[3000, 1000, 1000] and finalize with Enter.
    let mesh2 = mesh_box_solid(4, "MeshBoxB", [2000.0, 0.0, 0.0], [3000.0, 1000.0, 1000.0]);
    drv.feed(ParsedInputV1::AddSolids(vec![mesh2]));
    let done = drv.feed(ParsedInputV1::Enter);
    let plan = extract_ready(done);
    let FamilyPlanV1::VolumeMoments { report, options } = plan.family;

    // Persisted options survived retries:
    assert_eq!(options.units, ReportUnitsV1::Meters);
    assert!(!options.show_errors);
    assert_eq!(report.object_count, 2);
    assert_eq!(report.units_label, "meters");
    // Two 1m x 1m x 1m cubes separated by 2m center-to-center: V = 2 m^3, centroid x = 1.5 m
    assert!((report.scaled_result.volume - 2.0).abs() <= 1e-11);
    assert!((report.scaled_result.centroid[0] - 1.5).abs() <= 1e-11);
    // Ixx_c = 2 * (1/6) = 1/3; Iyy_c = Izz_c = 2 * (1/6 + 1 * 1^2) = 7/3
    assert!((report.scaled_result.centroid_moments[0] - 1.0 / 3.0).abs() <= 1e-10);
    assert!((report.scaled_result.centroid_moments[1] - 7.0 / 3.0).abs() <= 1e-10);
    assert!((report.scaled_result.centroid_moments[2] - 7.0 / 3.0).abs() <= 1e-10);
    assert!(!report.report_text.contains("+/-"));
}

#[test]
fn cancel_at_every_prompt_leaves_document_unchanged() {
    // 1. Cancel at initial prompt
    let (mut d1, _) = Driver::start(Vec::new(), VolumeMomentsOptionsV1::default());
    let s1 = d1.feed(ParsedInputV1::Cancel);
    assert_eq!(s1.outcome, StepOutcomeV1::Cancelled);
    assert!(d1.session.is_closed());

    // 2. Empty Enter at initial prompt cancels
    let (mut d2, _) = Driver::start(Vec::new(), VolumeMomentsOptionsV1::default());
    let s2 = d2.feed(ParsedInputV1::Enter);
    assert_eq!(s2.outcome, StepOutcomeV1::Cancelled);
    assert!(d2.session.is_closed());

    // 3. Cancel after AddSolids + Option change
    let (mut d3, _) = Driver::start(Vec::new(), VolumeMomentsOptionsV1::default());
    d3.feed(ParsedInputV1::Option(VolumeMomentsOptionV1::Units(
        ReportUnitsV1::Inches,
    )));
    d3.feed(ParsedInputV1::AddSolids(vec![box_solid(
        1,
        "Box",
        [0.0, 0.0, 0.0],
        [1.0, 1.0, 1.0],
    )]));
    let s3 = d3.feed(ParsedInputV1::Cancel);
    assert_eq!(s3.outcome, StepOutcomeV1::Cancelled);
    assert!(d3.session.is_closed());

    // 4. Cancel while awaiting host service reply
    let host_solid = SolidFactV1 {
        operand: OperandRefV1 {
            object_id: id(9),
            revision: 1,
            component: None,
        },
        name: "AnalyticSolid".to_owned(),
        kind: SolidKindV1::ClosedPolysurface,
        geometry: SolidGeometryV1::HostExact,
    };
    let (mut d4, step4) = Driver::start(vec![host_solid], VolumeMomentsOptionsV1::default());
    assert!(matches!(step4.outcome, StepOutcomeV1::AwaitService { .. }));
    let s4 = d4.feed(ParsedInputV1::Cancel);
    assert_eq!(s4.outcome, StepOutcomeV1::Cancelled);
    assert!(d4.session.is_closed());
}

#[test]
fn host_exact_service_flow_and_error_guards() {
    let host_op = OperandRefV1 {
        object_id: id(5),
        revision: 1,
        component: None,
    };
    let host_solid = SolidFactV1 {
        operand: host_op.clone(),
        name: "OcctMaster".to_owned(),
        kind: SolidKindV1::ClosedPolysurface,
        geometry: SolidGeometryV1::HostExact,
    };
    let (mut drv, begin_step) = Driver::start(vec![host_solid], VolumeMomentsOptionsV1::default());
    let req = match begin_step.outcome {
        StepOutcomeV1::AwaitService { request, .. } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };

    // Stale revision event is rejected without changing session.
    let stale_ev = EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(drv.next_request, REVISION - 1),
        value: EventValueV1::Parsed(ParsedInputV1::Cancel),
    };
    assert_eq!(
        drv.try_feed_raw(stale_ev).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );
    assert!(!drv.session.is_closed());

    // Resolve using exact pure_core result as host fixture.
    let box_b = box_solid(5, "OcctMaster", [0.0, 0.0, 0.0], [2.0, 3.0, 5.0]);
    let SolidGeometryV1::NurbsFaces(faces) = box_b.geometry else {
        unreachable!()
    };
    let inputs: Vec<NurbsFaceInput<'_>> = faces
        .iter()
        .map(|f| NurbsFaceInput {
            rational: f.rational,
            order: f.order,
            count: f.count,
            knots_u: &f.knots_u,
            knots_v: &f.knots_v,
            cvs: &f.cvs,
            orientation_reversed: f.orientation_reversed,
        })
        .collect();
    let computed = nurbs_solid_volume_moments(&inputs).unwrap();

    let done = drv.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::SolidMomentsResolved {
            parts: vec![HostSolidMassV1 {
                operand: host_op,
                name: "OcctMaster".to_owned(),
                is_closed: true,
                moments: Some(computed),
            }],
        },
    });
    let plan = extract_ready(done);
    let FamilyPlanV1::VolumeMoments { report, .. } = plan.family;
    assert!((report.raw_result.volume - 30.0).abs() <= 1e-11);
}

#[test]
fn regression_revision_invalidation_dedup_reply_matching_units_and_payload_budget() {
    // 1. Revision advance invalidates cached AddSolids selection.
    let (mut drv, _) = Driver::start(Vec::new(), VolumeMomentsOptionsV1::default());
    drv.feed(ParsedInputV1::AddSolids(vec![box_solid(
        1,
        "CachedBox",
        [0.0, 0.0, 0.0],
        [1.0, 1.0, 1.0],
    )]));
    drv.revision += 1;
    let inv = drv.feed(ParsedInputV1::Enter);
    match &inv.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            selected_count,
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::StaleRevision);
            assert_eq!(*selected_count, 0);
        }
        other => panic!("expected StaleRevision retryable prompt, got {other:?}"),
    }

    // 2. Duplicate operands in SelectSolids are deduplicated.
    let dup = box_solid(2, "DupBox", [0.0, 0.0, 0.0], [2.0, 3.0, 5.0]);
    let (_, dup_step) = Driver::start(vec![dup.clone(), dup], VolumeMomentsOptionsV1::default());
    let FamilyPlanV1::VolumeMoments { report, .. } = extract_ready(dup_step).family;
    assert_eq!(report.object_count, 1);
    assert!((report.raw_result.volume - 30.0).abs() <= 1e-11);

    // 3. Unknown model unit retains model-unit label instead of mislabeling; Kilometers -> Meters converts.
    let mut inp_unk = base_input(
        vec![box_solid(3, "FurlongBox", [0.0, 0.0, 0.0], [1.0, 1.0, 1.0])],
        VolumeMomentsOptionsV1 {
            units: ReportUnitsV1::Meters,
            ..VolumeMomentsOptionsV1::default()
        },
    );
    inp_unk.family.model_unit = "Furlongs".to_owned();
    let (_, unk_step) = Session::begin(inp_unk).unwrap();
    let FamilyPlanV1::VolumeMoments {
        report: unk_rep, ..
    } = extract_ready(unk_step).family;
    assert_eq!(unk_rep.units_label, "furlongs");
    assert!((unk_rep.unit_scale - 1.0).abs() < 1e-15);

    let mut inp_km = base_input(
        vec![box_solid(4, "KmBox", [0.0, 0.0, 0.0], [1.0, 1.0, 1.0])],
        VolumeMomentsOptionsV1 {
            units: ReportUnitsV1::Meters,
            ..VolumeMomentsOptionsV1::default()
        },
    );
    inp_km.family.model_unit = "Kilometers".to_owned();
    let (_, km_step) = Session::begin(inp_km).unwrap();
    let FamilyPlanV1::VolumeMoments { report: km_rep, .. } = extract_ready(km_step).family;
    assert_eq!(km_rep.units_label, "meters");
    assert!((km_rep.scaled_result.volume - 1e9).abs() / 1e9 < 1e-12);

    // 4. Retryable NamedRefusal keeps session open; mismatched SolidMomentsResolved rejects without dropping pending.
    let op_a = OperandRefV1 {
        object_id: id(10),
        revision: 1,
        component: None,
    };
    let op_b = OperandRefV1 {
        object_id: id(11),
        revision: 1,
        component: None,
    };
    let op_c = OperandRefV1 {
        object_id: id(12),
        revision: 1,
        component: None,
    };
    let host_b = SolidFactV1 {
        operand: op_b.clone(),
        name: "HostB".to_owned(),
        kind: SolidKindV1::ClosedPolysurface,
        geometry: SolidGeometryV1::HostExact,
    };
    let local_a = box_solid(10, "LocalA", [0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    let (mut hdrv, hstep) = Driver::start(
        vec![local_a, host_b],
        VolumeMomentsOptionsV1 {
            units: ReportUnitsV1::Feet,
            ..VolumeMomentsOptionsV1::default()
        },
    );
    let req = match hstep.outcome {
        StepOutcomeV1::AwaitService { request, .. } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };

    // Reply containing unrequested op_c fails with ReplyMismatch and leaves pending intact.
    let bad_reply = EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(hdrv.next_request, hdrv.revision),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION,
            correlation: req.correlation,
            result: FamilyServiceResultV1::SolidMomentsResolved {
                parts: vec![HostSolidMassV1 {
                    operand: op_c,
                    name: "Unrequested".to_owned(),
                    is_closed: true,
                    moments: None,
                }],
            },
        }),
    };
    assert_eq!(
        hdrv.try_feed_raw(bad_reply).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );
    assert!(hdrv.session.pending_service().is_some());

    // Retryable NamedRefusal reopens selection with options preserved.
    let retry_refusal = hdrv.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: SCHEMA_VERSION,
                code: ErrorCodeV1::OpenObjectRefused,
                correlation: None,
                field: FamilyFieldV1::Selection,
                diagnostic: "HostB temporarily unavailable".to_owned(),
                retryable: true,
            },
        }),
    });
    assert!(!hdrv.session.is_closed());
    assert_eq!(hdrv.session.options().units, ReportUnitsV1::Feet);
    assert!(matches!(
        retry_refusal.outcome,
        StepOutcomeV1::AwaitInput { .. }
    ));

    // 5. Aggregate payload budget rejects 2049 solids with 16384-byte names (> 32 MiB).
    let big_name = "x".repeat(MAX_TEXT_BYTES);
    let too_many: Vec<SolidFactV1> = (1..=2049u32)
        .map(|k| {
            let mut oid = [0u8; 16];
            oid[..4].copy_from_slice(&k.to_le_bytes());
            SolidFactV1 {
                operand: OperandRefV1 {
                    object_id: oid,
                    revision: 1,
                    component: None,
                },
                name: big_name.clone(),
                kind: SolidKindV1::OpenSurface,
                geometry: SolidGeometryV1::None,
            }
        })
        .collect();
    let (mut bdrv, _) = Driver::start(Vec::new(), VolumeMomentsOptionsV1::default());
    let budget_ev = EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(bdrv.next_request, bdrv.revision),
        value: EventValueV1::Parsed(ParsedInputV1::SelectSolids(too_many)),
    };
    assert_eq!(
        bdrv.try_feed_raw(budget_ev).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );
    let _ = op_a;
    let _ = op_b;
}

#[test]
fn regression_round2_service_revision_advance_object_revisions_and_indexed_batch() {
    // 1. Advancing document revision while awaiting HostExact service invalidates pending work,
    //    preserves options, commits the new revision, and reopens solid selection.
    let host_op = OperandRefV1 {
        object_id: id(21),
        revision: 2,
        component: None,
    };
    let host_solid = SolidFactV1 {
        operand: host_op.clone(),
        name: "HostSolid".to_owned(),
        kind: SolidKindV1::ClosedPolysurface,
        geometry: SolidGeometryV1::HostExact,
    };
    let (mut drv, _) = Driver::start(
        Vec::new(),
        VolumeMomentsOptionsV1 {
            units: ReportUnitsV1::Meters,
            ..VolumeMomentsOptionsV1::default()
        },
    );
    let srv_step = drv.feed(ParsedInputV1::SelectSolids(vec![host_solid]));
    let req = match srv_step.outcome {
        StepOutcomeV1::AwaitService { request, .. } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };

    // Document advances to revision 13 and stale rev-12 reply arrives -> reopens SelectSolids!
    drv.revision += 1;
    let stale_srv = drv.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::SolidMomentsResolved {
            parts: vec![HostSolidMassV1 {
                operand: host_op.clone(),
                name: "HostSolid".to_owned(),
                is_closed: true,
                moments: None,
            }],
        },
    });
    assert!(!drv.session.is_closed());
    assert!(drv.session.pending_service().is_none());
    assert_eq!(drv.session.options().units, ReportUnitsV1::Meters);
    assert!(matches!(
        stale_srv.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ref err),
            selected_count: 0,
            ..
        } if err.code == ErrorCodeV1::StaleRevision
    ));

    // Also test direct SelectSolids at a newer revision while pending HostExact is open.
    let (mut drv2, begin_srv) = Driver::start(
        vec![SolidFactV1 {
            operand: host_op.clone(),
            name: "HostA".to_owned(),
            kind: SolidKindV1::ClosedPolysurface,
            geometry: SolidGeometryV1::HostExact,
        }],
        VolumeMomentsOptionsV1::default(),
    );
    assert!(matches!(
        begin_srv.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));
    drv2.revision += 1;
    // Submitting old revision=1 for id(21) (already seen at revision=2) is rejected as StaleRevision!
    let mut old_fact = box_solid(21, "HostA", [0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    old_fact.operand.revision = 1;
    let old_ev = EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(drv2.next_request, drv2.revision),
        value: EventValueV1::Parsed(ParsedInputV1::SelectSolids(vec![old_fact])),
    };
    assert_eq!(
        drv2.try_feed_raw(old_ev).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );
    // Submitting refreshed revision=3 succeeds directly!
    let mut fresh_fact = box_solid(21, "HostA", [0.0, 0.0, 0.0], [2.0, 2.0, 2.0]);
    fresh_fact.operand.revision = 3;
    let fresh_step = drv2.feed(ParsedInputV1::SelectSolids(vec![fresh_fact]));
    let FamilyPlanV1::VolumeMoments { report, .. } = extract_ready(fresh_step).family;
    assert!((report.raw_result.volume - 8.0).abs() <= 1e-11);

    // 2. Large HostExact batch (5,000 operands) deduplicates and matches reply quickly via hashing.
    let base_moments = match box_solid(30, "Unit", [0.0, 0.0, 0.0], [1.0, 1.0, 1.0]).geometry {
        SolidGeometryV1::NurbsFaces(faces) => {
            let inputs: Vec<NurbsFaceInput<'_>> = faces
                .iter()
                .map(|f| NurbsFaceInput {
                    rational: f.rational,
                    order: f.order,
                    count: f.count,
                    knots_u: &f.knots_u,
                    knots_v: &f.knots_v,
                    cvs: &f.cvs,
                    orientation_reversed: f.orientation_reversed,
                })
                .collect();
            nurbs_solid_volume_moments(&inputs).unwrap()
        }
        _ => unreachable!(),
    };
    let large_ops: Vec<OperandRefV1> = (1..=5000u32)
        .map(|k| {
            let mut oid = [0u8; 16];
            oid[..4].copy_from_slice(&k.to_le_bytes());
            OperandRefV1 {
                object_id: oid,
                revision: 1,
                component: None,
            }
        })
        .collect();
    let large_solids: Vec<SolidFactV1> = large_ops
        .iter()
        .enumerate()
        .map(|(idx, op)| SolidFactV1 {
            operand: op.clone(),
            name: format!("S{idx}"),
            kind: SolidKindV1::ClosedPolysurface,
            geometry: SolidGeometryV1::HostExact,
        })
        .collect();
    let (mut ldrv, lstep) = Driver::start(large_solids, VolumeMomentsOptionsV1::default());
    let lreq = match lstep.outcome {
        StepOutcomeV1::AwaitService { request, .. } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let lparts: Vec<HostSolidMassV1> = large_ops
        .into_iter()
        .rev()
        .enumerate()
        .map(|(idx, op)| HostSolidMassV1 {
            operand: op,
            name: format!("S{idx}"),
            is_closed: true,
            moments: Some(base_moments),
        })
        .collect();
    let ldone = ldrv.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: lreq.correlation,
        result: FamilyServiceResultV1::SolidMomentsResolved { parts: lparts },
    });
    let FamilyPlanV1::VolumeMoments {
        report: lreport, ..
    } = extract_ready(ldone).family;
    assert_eq!(lreport.object_count, 5000);
    assert!((lreport.raw_result.volume - 5000.0).abs() <= 1e-7);
}

#[test]
fn regression_round3_bounds_error_validity_plan_operands_scientific_format_and_components() {
    // 1. Maximum-length object name (MAX_TEXT_BYTES) produces valid ErrorV1 on refusal and valid
    //    PlanV1 on acceptance without overflowing report_text or diagnostic limits.
    let long_name = "S".repeat(MAX_TEXT_BYTES);
    let open_long = SolidFactV1 {
        operand: OperandRefV1 {
            object_id: id(40),
            revision: 1,
            component: None,
        },
        name: long_name.clone(),
        kind: SolidKindV1::OpenPolysurface,
        geometry: SolidGeometryV1::None,
    };
    let (_, open_step) = Driver::start(vec![open_long], VolumeMomentsOptionsV1::default());
    match open_step.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            assert!(err.validate().is_ok());
            assert!(err.diagnostic.len() <= MAX_TEXT_BYTES);
        }
        other => panic!("expected retryable AwaitInput, got {other:?}"),
    }

    let closed_long = box_solid(41, &long_name, [0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    let (_, closed_step) = Driver::start(vec![closed_long], VolumeMomentsOptionsV1::default());
    let mut plan = extract_ready(closed_step);
    assert!(plan.validate().is_ok());
    let FamilyPlanV1::VolumeMoments { report, .. } = &plan.family;
    assert_eq!(report.object_names[0], long_name);
    assert!(report.report_text.len() <= MAX_TEXT_BYTES);

    // 2. PlanV1::validate rejects tampering that clears expected_operands.
    plan.expected_operands.clear();
    assert!(plan.validate().is_err());

    // 3. Invalid begin correlation (nil session_id) emits an ErrorV1 whose validate() succeeds.
    let mut bad_begin = base_input(Vec::new(), VolumeMomentsOptionsV1::default());
    bad_begin.correlation.session_id = 0;
    let err_nil = Session::begin(bad_begin).unwrap_err();
    assert!(err_nil.validate().is_ok());
    assert!(err_nil.correlation.is_none());

    // 4. 1 mm unit cube reported in Meters keeps small nonzero moments visible in report_text.
    let mm_box = box_solid(42, "SmallMmBox", [0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    let (_, mm_step) = Driver::start(
        vec![mm_box],
        VolumeMomentsOptionsV1 {
            units: ReportUnitsV1::Meters,
            ..VolumeMomentsOptionsV1::default()
        },
    );
    let FamilyPlanV1::VolumeMoments { report: mm_rep, .. } = extract_ready(mm_step).family;
    assert!(mm_rep.report_text.contains("1.000000000e-9"));
    assert!(mm_rep.report_text.contains("1.666666667e-16"));

    // 5. Sub-object component operand is rejected (VolumeMoments acts only on closed whole solids).
    let mut sub_comp = box_solid(43, "BoxFace", [0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
    sub_comp.operand.component = Some(ComponentRefV1 {
        owner_id: id(43),
        kind: ComponentKindV1::Face,
        occurrence: 0,
        revision: 1,
    });
    assert_eq!(
        Session::begin(base_input(
            vec![sub_comp],
            VolumeMomentsOptionsV1::default()
        ))
        .unwrap_err()
        .code,
        ErrorCodeV1::UnsupportedRoute
    );
}
