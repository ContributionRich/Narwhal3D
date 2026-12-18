//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact geometry, STEP AP214/AP203 round-trip coordinate verification,
//! rotated CPlane alignment, read-only snapshot immutability, and error-handling
//! tests for `narwhal_pure_core::export_with_origin` (#968).

use narwhal_pure_core::export_with_origin::{
    export_with_origin, parse_step_verification, transform_export_object, AnalyticBox,
    AnalyticCylinder, AnalyticFrame, AnalyticNurbsCurve, AnalyticSphere, BuildRecipe,
    CPlaneOrientation, DisplayProxy, ExactMaster, ExportError, ExportFormat, ExportObject,
    ExportOptions, ModelUnit, OriginFrameTransform, StepSchema, StepSurfaceKind,
};

fn vec3_close(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
    (a[0] - b[0]).abs() <= tol && (a[1] - b[1]).abs() <= tol && (a[2] - b[2]).abs() <= tol
}

#[test]
fn box_corner_at_100_50_0_exports_to_origin_in_master_recipe_and_step() {
    let box_geom = AnalyticBox::new_axis_aligned([100.0, 50.0, 0.0], 20.0, 10.0, 5.0)
        .expect("valid analytic box");
    let obj = ExportObject::box_object([1u8; 16], "WidgetBox", "Default", box_geom)
        .expect("coherent box object");
    let snapshot_before = obj.clone();
    let objects = vec![obj];

    let options = ExportOptions {
        format: ExportFormat::Step,
        step_schema: StepSchema::Ap214,
        unit: ModelUnit::Millimeters,
        ..ExportOptions::default()
    };

    let output = export_with_origin(
        &objects,
        [100.0, 50.0, 0.0],
        CPlaneOrientation::WORLD_TOP,
        "widget_origin.step",
        &options,
    )
    .expect("STEP export succeeds");

    // 1. Live document object snapshot was NOT mutated.
    assert_eq!(objects[0], snapshot_before);
    assert_eq!(output.object_count, 1);
    assert_eq!(output.analytic_solid_count, 1);

    // 2. Exact master and parametric recipe are BOTH transformed to (0, 0, 0).
    let tx_obj = &output.transformed_objects[0];
    match &tx_obj.master {
        ExactMaster::Box(tx_box) => {
            assert!(vec3_close(tx_box.frame.origin, [0.0, 0.0, 0.0], 1e-12));
            let corners = tx_box.corners().expect("corners");
            assert!(vec3_close(corners[0], [0.0, 0.0, 0.0], 1e-12));
            assert!(vec3_close(corners[7], [20.0, 10.0, 5.0], 1e-12));
        }
        other => panic!("expected analytic Box master, got {other:?}"),
    }
    match &tx_obj.recipe {
        BuildRecipe::Box { frame, dx, dy, dz } => {
            assert!(vec3_close(frame.origin, [0.0, 0.0, 0.0], 1e-12));
            assert_eq!((*dx, *dy, *dz), (20.0, 10.0, 5.0));
        }
        other => panic!("expected Box recipe, got {other:?}"),
    }

    // 3. Re-parse exported STEP file and verify exact face origins and vertices
    //    directly from the STEP entity tree (ignoring display_proxy completely).
    let verified = parse_step_verification(&output.bytes).expect("STEP parses cleanly");
    assert_eq!(verified.schema, StepSchema::Ap214);
    assert_eq!(verified.unit_token, "MM");
    assert_eq!(verified.solid_count, 1);
    assert_eq!(verified.faces.len(), 6);
    assert!(verified
        .faces
        .iter()
        .all(|f| f.surface_kind == StepSurfaceKind::Plane));

    // Must contain a vertex at (0, 0, 0) and (20, 10, 5), and NO vertex near (100, 50, 0).
    assert!(verified
        .vertices
        .iter()
        .any(|v| vec3_close(*v, [0.0, 0.0, 0.0], 1e-9)));
    assert!(verified
        .vertices
        .iter()
        .any(|v| vec3_close(*v, [20.0, 10.0, 5.0], 1e-9)));
    assert!(!verified
        .vertices
        .iter()
        .any(|v| vec3_close(*v, [100.0, 50.0, 0.0], 1e-6)));

    // Verify face origins: bottom/front/left faces lie at (0, 0, 0),
    // top face at z=5, back face at y=10, right face at x=20.
    assert!(verified
        .faces
        .iter()
        .any(|f| vec3_close(f.origin, [0.0, 0.0, 0.0], 1e-9)
            && vec3_close(f.normal, [0.0, 0.0, -1.0], 1e-9)));
    assert!(verified
        .faces
        .iter()
        .any(|f| vec3_close(f.origin, [0.0, 0.0, 5.0], 1e-9)
            && vec3_close(f.normal, [0.0, 0.0, 1.0], 1e-9)));
    assert!(verified
        .faces
        .iter()
        .any(|f| vec3_close(f.origin, [20.0, 0.0, 0.0], 1e-9)
            && vec3_close(f.normal, [1.0, 0.0, 0.0], 1e-9)));
}

#[test]
fn rotated_cplane_90_deg_about_z_aligns_exported_box_to_new_world_axes() {
    // CPlane rotated +90 deg around Z:
    // cplane_x = (0, 1, 0), cplane_y = (-1, 0, 0), cplane_z = (0, 0, 1).
    let cplane = CPlaneOrientation {
        origin: [10.0, 20.0, 30.0],
        x_axis: [0.0, 1.0, 0.0],
        y_axis: [-1.0, 0.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };
    let box_frame = AnalyticFrame::from_xy([10.0, 20.0, 30.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0])
        .expect("rotated box frame");
    let box_geom = AnalyticBox::new_in_frame(box_frame, 12.0, 8.0, 4.0).expect("box");
    let obj = ExportObject::box_object([2u8; 16], "RotatedBox", "LayerA", box_geom).expect("obj");

    let options = ExportOptions {
        format: ExportFormat::Step,
        step_schema: StepSchema::Ap203,
        unit: ModelUnit::Inches,
        ..ExportOptions::default()
    };

    let output = export_with_origin(
        &[obj],
        [10.0, 20.0, 30.0],
        cplane,
        "rotated_ap203.step",
        &options,
    )
    .expect("rotated export succeeds");

    // In the exported world frame, the box must now be strictly axis-aligned at [0,12] x [0,8] x [0,4].
    let tx_obj = &output.transformed_objects[0];
    match &tx_obj.master {
        ExactMaster::Box(tx_box) => {
            assert!(vec3_close(tx_box.frame.origin, [0.0, 0.0, 0.0], 1e-12));
            assert!(vec3_close(tx_box.frame.x_axis, [1.0, 0.0, 0.0], 1e-12));
            assert!(vec3_close(tx_box.frame.y_axis, [0.0, 1.0, 0.0], 1e-12));
            assert!(vec3_close(tx_box.frame.z_axis, [0.0, 0.0, 1.0], 1e-12));
            let corners = tx_box.corners().expect("corners");
            assert!(vec3_close(corners[0], [0.0, 0.0, 0.0], 1e-12));
            assert!(vec3_close(corners[1], [12.0, 0.0, 0.0], 1e-12));
            assert!(vec3_close(corners[2], [0.0, 8.0, 0.0], 1e-12));
            assert!(vec3_close(corners[4], [0.0, 0.0, 4.0], 1e-12));
            assert!(vec3_close(corners[7], [12.0, 8.0, 4.0], 1e-12));
        }
        other => panic!("expected Box master, got {other:?}"),
    }
    match &tx_obj.recipe {
        BuildRecipe::Box { frame, .. } => {
            assert!(vec3_close(frame.origin, [0.0, 0.0, 0.0], 1e-12));
            assert!(vec3_close(frame.x_axis, [1.0, 0.0, 0.0], 1e-12));
            assert!(vec3_close(frame.y_axis, [0.0, 1.0, 0.0], 1e-12));
        }
        other => panic!("expected Box recipe, got {other:?}"),
    }

    let verified = parse_step_verification(&output.bytes).expect("AP203 STEP parses");
    assert_eq!(verified.schema, StepSchema::Ap203);
    assert_eq!(verified.unit_token, "INCH");
    assert!(verified
        .vertices
        .iter()
        .any(|v| vec3_close(*v, [12.0, 8.0, 4.0], 1e-9)));
    assert!(verified
        .faces
        .iter()
        .any(|f| vec3_close(f.origin, [12.0, 0.0, 0.0], 1e-9)
            && vec3_close(f.normal, [1.0, 0.0, 0.0], 1e-9)));
}

#[test]
fn cylinder_sphere_and_nurbs_preserve_exact_analytic_geometry_across_formats() {
    let cyl = AnalyticCylinder {
        frame: AnalyticFrame::at([5.0, 5.0, 10.0]),
        radius: 3.0,
        height: 7.0,
    };
    let cyl_obj = ExportObject::cylinder_object([3u8; 16], "Pin", "Parts", cyl).expect("cyl");
    let sphere_obj = ExportObject::sphere_object(
        [4u8; 16],
        "Ball",
        "Parts",
        AnalyticSphere {
            frame: AnalyticFrame::at([5.0, 5.0, 10.0]),
            radius: 2.5,
        },
    )
    .expect("sphere");

    let step_out = export_with_origin(
        &[cyl_obj.clone(), sphere_obj.clone()],
        [5.0, 5.0, 10.0],
        CPlaneOrientation::WORLD_TOP,
        "assy.step",
        &ExportOptions::default(),
    )
    .expect("STEP export");
    let verified = parse_step_verification(&step_out.bytes).expect("STEP parse");
    assert_eq!(verified.solid_count, 2);
    assert!(verified
        .faces
        .iter()
        .any(|f| f.surface_kind == StepSurfaceKind::CylindricalSurface
            && vec3_close(f.origin, [0.0, 0.0, 0.0], 1e-9)));
    assert!(verified
        .faces
        .iter()
        .any(|f| f.surface_kind == StepSurfaceKind::SphericalSurface
            && vec3_close(f.origin, [0.0, 0.0, 0.0], 1e-9)));

    // OBJ, STL (binary & ASCII), IGES, and 3DM snapshot formats all transform cleanly.
    for (path, format, binary_stl) in [
        ("out.obj", ExportFormat::Obj, true),
        ("out_bin.stl", ExportFormat::Stl, true),
        ("out_asc.stl", ExportFormat::Stl, false),
        ("out.iges", ExportFormat::Iges, true),
        ("out.3dm", ExportFormat::OpenNurbs3dm, true),
    ] {
        let out = export_with_origin(
            std::slice::from_ref(&cyl_obj),
            [5.0, 5.0, 10.0],
            CPlaneOrientation::WORLD_TOP,
            path,
            &ExportOptions {
                format,
                binary_stl,
                ..ExportOptions::default()
            },
        )
        .expect("format export succeeds");
        assert!(!out.bytes.is_empty());
    }

    // NURBS curve transforms control points while preserving weights and knots.
    let nurbs_obj = ExportObject {
        id: [5u8; 16],
        name: "ArcCurve".to_owned(),
        layer: "Curves".to_owned(),
        master: ExactMaster::NurbsCurve(AnalyticNurbsCurve {
            degree: 2,
            rational: true,
            closed: false,
            control_points: vec![
                [10.0, 0.0, 0.0, 1.0],
                [10.0, 10.0, 0.0, std::f64::consts::FRAC_1_SQRT_2],
            ],
            knots: vec![0.0, 0.0, 1.0, 1.0],
        }),
        recipe: BuildRecipe::NurbsCurve {
            degree: 2,
            rational: true,
            closed: false,
            control_points: vec![
                [10.0, 0.0, 0.0, 1.0],
                [10.0, 10.0, 0.0, std::f64::consts::FRAC_1_SQRT_2],
            ],
            knots: vec![0.0, 0.0, 1.0, 1.0],
        },
        display_proxy: DisplayProxy {
            vertices: vec![[10.0, 0.0, 0.0], [10.0, 10.0, 0.0]],
            triangles: Vec::new(),
        },
    };
    let xf =
        OriginFrameTransform::build([10.0, 0.0, 0.0], CPlaneOrientation::WORLD_TOP).expect("xform");
    let tx_nurbs = transform_export_object(&nurbs_obj, &xf).expect("transform nurbs");
    match &tx_nurbs.master {
        ExactMaster::NurbsCurve(c) => {
            assert!(vec3_close(
                [
                    c.control_points[0][0],
                    c.control_points[0][1],
                    c.control_points[0][2]
                ],
                [0.0, 0.0, 0.0],
                1e-12
            ));
            assert_eq!(c.control_points[1][3], std::f64::consts::FRAC_1_SQRT_2);
        }
        other => panic!("expected NurbsCurve, got {other:?}"),
    }
}

#[test]
fn refuses_mesh_only_for_step_and_invalid_inputs_without_panicking() {
    let box_obj = ExportObject::box_object(
        [6u8; 16],
        "ValidBox",
        "Default",
        AnalyticBox::new_axis_aligned([0.0, 0.0, 0.0], 1.0, 1.0, 1.0).expect("box"),
    )
    .expect("box obj");

    // Empty selection
    assert_eq!(
        export_with_origin(
            &[],
            [0.0, 0.0, 0.0],
            CPlaneOrientation::WORLD_TOP,
            "a.step",
            &ExportOptions::default(),
        ),
        Err(ExportError::EmptySelection)
    );

    // Invalid / empty file path
    for bad_path in ["", "   ", "dir/", "dir\\", ".step", "bad\0name.step"] {
        assert_eq!(
            export_with_origin(
                std::slice::from_ref(&box_obj),
                [0.0, 0.0, 0.0],
                CPlaneOrientation::WORLD_TOP,
                bad_path,
                &ExportOptions::default(),
            ),
            Err(ExportError::InvalidFilePath)
        );
    }

    // Unsupported extension
    assert_eq!(
        ExportFormat::from_extension("model.dwg"),
        Err(ExportError::UnsupportedExtension)
    );

    // Non-finite base point
    assert_eq!(
        export_with_origin(
            std::slice::from_ref(&box_obj),
            [f64::INFINITY, 0.0, 0.0],
            CPlaneOrientation::WORLD_TOP,
            "a.step",
            &ExportOptions::default(),
        ),
        Err(ExportError::NonFinite)
    );

    // Degenerate / non-orthogonal CPlane
    assert_eq!(
        export_with_origin(
            std::slice::from_ref(&box_obj),
            [0.0, 0.0, 0.0],
            CPlaneOrientation {
                origin: [0.0; 3],
                x_axis: [1.0, 0.0, 0.0],
                y_axis: [1.0, 1.0, 0.0],
                z_axis: [0.0, 0.0, 1.0],
            },
            "a.step",
            &ExportOptions::default(),
        ),
        Err(ExportError::NonOrthogonalCPlane)
    );

    // Mesh-only object refused for STEP export
    let mesh_obj = ExportObject {
        id: [7u8; 16],
        name: "FacetSoup".to_owned(),
        layer: "Default".to_owned(),
        master: ExactMaster::MeshOnly {
            vertices: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            triangles: vec![[0, 1, 2]],
        },
        recipe: BuildRecipe::MeshOnly,
        display_proxy: DisplayProxy {
            vertices: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            triangles: vec![[0, 1, 2]],
        },
    };
    assert_eq!(
        export_with_origin(
            &[mesh_obj],
            [0.0, 0.0, 0.0],
            CPlaneOrientation::WORLD_TOP,
            "mesh.step",
            &ExportOptions::default(),
        ),
        Err(ExportError::NonAnalyticMasterForStep)
    );
}
