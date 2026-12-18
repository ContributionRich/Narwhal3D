//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for `narwhal_pure_core::obj_export` (Issue #971).

use narwhal_pure_core::obj_export::{
    expand_opennurbs_knots, export_obj, export_obj_with_budget, format_sig_figs, ExportGeometry,
    ExportObject, GeometryMode, LineEndings, MeshData, NamingMode, NurbsCurve2dData,
    NurbsCurveData, NurbsSurfaceData, ObjColor, ObjExportError, ObjExportOptions, PolylineData,
    PolylineStyle, TrimCurveData, TrimLoopData, TrimMode, MAX_TESS_STEPS_PER_AXIS,
};

fn unit_cube_unwelded() -> MeshData {
    // 6 quad faces with unshared corner vertices (24 vertices total, 8 unique corners).
    let corners = [
        [0.0, 0.0, 0.0], // 0
        [1.0, 0.0, 0.0], // 1
        [1.0, 1.0, 0.0], // 2
        [0.0, 1.0, 0.0], // 3
        [0.0, 0.0, 1.0], // 4
        [1.0, 0.0, 1.0], // 5
        [1.0, 1.0, 1.0], // 6
        [0.0, 1.0, 1.0], // 7
    ];
    let quad_idx = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];
    let mut vertices = Vec::with_capacity(24);
    let mut faces = Vec::with_capacity(6);
    for q in quad_idx {
        let base = vertices.len();
        for &c in &q {
            vertices.push(corners[c]);
        }
        faces.push(vec![base, base + 1, base + 2, base + 3]);
    }
    MeshData { vertices, faces }
}

fn unit_cube_shared() -> MeshData {
    MeshData {
        vertices: vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 1.0],
            [1.0, 1.0, 1.0],
            [0.0, 1.0, 1.0],
        ],
        faces: vec![
            vec![0, 3, 2, 1],
            vec![4, 5, 6, 7],
            vec![0, 1, 5, 4],
            vec![1, 2, 6, 5],
            vec![2, 3, 7, 6],
            vec![3, 0, 4, 7],
        ],
    }
}

fn rational_quarter_circle_curve() -> NurbsCurveData {
    let w = std::f64::consts::FRAC_1_SQRT_2;
    NurbsCurveData {
        degree: 2,
        rational: true,
        control_points: vec![
            [1.0, 0.0, 0.0, 1.0],
            [1.0, 1.0, 0.0, w],
            [0.0, 1.0, 0.0, 1.0],
        ],
        knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        domain: [0.0, 1.0],
    }
}

fn exact_bicubic_patch(with_trim: bool) -> NurbsSurfaceData {
    let mut control_points = Vec::with_capacity(16);
    for j in 0..4 {
        for i in 0..4 {
            let x = i as f64;
            let y = j as f64;
            let z = if (1..=2).contains(&i) && (1..=2).contains(&j) {
                0.75
            } else {
                0.0
            };
            control_points.push([x, y, z, 1.0]);
        }
    }
    let trim_loops = if with_trim {
        vec![TrimLoopData::outer(vec![TrimCurveData::Nurbs2d(
            NurbsCurve2dData {
                degree: 2,
                rational: true,
                control_points: vec![
                    [0.5, 0.1, 1.0],
                    [0.9, 0.1, 0.85],
                    [0.9, 0.9, 1.0],
                    [0.1, 0.9, 0.85],
                    [0.5, 0.1, 1.0],
                ],
                knots: vec![0.0, 0.0, 0.0, 0.5, 0.5, 1.0, 1.0, 1.0],
                domain: [0.0, 1.0],
            },
        )])]
    } else {
        Vec::new()
    };

    NurbsSurfaceData {
        degree_u: 3,
        degree_v: 3,
        rational: false,
        cv_count_u: 4,
        cv_count_v: 4,
        control_points,
        knots_u: vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
        knots_v: vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
        domain_u: [0.0, 1.0],
        domain_v: [0.0, 1.0],
        trim_loops,
    }
}

#[test]
fn cube_with_map_z_to_y_rotates_right_handed() {
    let obj = ExportObject {
        name: Some("UnitCube".into()),
        layer: Some("Default".into()),
        color: None,
        geometry: ExportGeometry::Mesh(unit_cube_shared()),
    };
    let opts = ObjExportOptions {
        map_z_to_y: true,
        export_mtl: false,
        ..ObjExportOptions::default()
    };
    let out = export_obj(&[obj], &opts).expect("export succeeds");
    let text = String::from_utf8(out.obj_bytes).expect("utf8");
    let vertices: Vec<&str> = text.lines().filter(|l| l.starts_with("v ")).collect();
    assert_eq!(vertices.len(), 8);
    // (0, 0, 1) -> (0, 1, 0)
    assert!(
        vertices.contains(&"v 0 1 0"),
        "expected (0,0,1) mapped to (0,1,0), got: {vertices:?}"
    );
    // (0, 1, 0) -> (0, 0, -1)
    assert!(
        vertices.contains(&"v 0 0 -1"),
        "expected (0,1,0) mapped to (0,0,-1), got: {vertices:?}"
    );
    // (1, 1, 1) -> (1, 1, -1)
    assert!(
        vertices.contains(&"v 1 1 -1"),
        "expected (1,1,1) mapped to (1,1,-1), got: {vertices:?}"
    );
}

#[test]
fn significant_digits_6_limits_printed_digits() {
    assert_eq!(format_sig_figs(1.23456789, 6).expect("format"), "1.23457");
    let obj = ExportObject {
        name: Some("Precise".into()),
        layer: None,
        color: None,
        geometry: ExportGeometry::Mesh(MeshData {
            vertices: vec![
                [1.23456789, 0.000123456789, -9876.54321],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
            faces: vec![vec![0, 1, 2]],
        }),
    };
    let opts = ObjExportOptions {
        significant_digits: 6,
        export_mtl: false,
        ..ObjExportOptions::default()
    };
    let out = export_obj(&[obj], &opts).expect("export succeeds");
    let text = String::from_utf8(out.obj_bytes).expect("utf8");
    assert!(text.contains("v 1.23457 0.000123457 -9876.54\n"));
    assert!(!text.contains("1.23456789"));
}

#[test]
fn material_file_lists_one_material_per_distinct_object_color_and_matches_usemtl() {
    let red = ObjColor::from_rgb_u8(255, 0, 0);
    let blue = ObjColor::from_rgb_u8(0, 0, 255);
    let tri = MeshData {
        vertices: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        faces: vec![vec![0, 1, 2]],
    };
    let objects = vec![
        ExportObject {
            name: Some("RedA".into()),
            layer: Some("L1".into()),
            color: Some(red),
            geometry: ExportGeometry::Mesh(tri.clone()),
        },
        ExportObject {
            name: Some("BlueB".into()),
            layer: Some("L2".into()),
            color: Some(blue),
            geometry: ExportGeometry::Mesh(tri.clone()),
        },
        ExportObject {
            name: Some("RedC".into()),
            layer: Some("L1".into()),
            color: Some(red),
            geometry: ExportGeometry::Mesh(tri),
        },
    ];
    let opts = ObjExportOptions {
        export_mtl: true,
        mtl_filename: Some("scene.mtl".into()),
        ..ObjExportOptions::default()
    };
    let out = export_obj(&objects, &opts).expect("export succeeds");
    assert_eq!(out.stats.material_count, 2);
    let obj_text = String::from_utf8(out.obj_bytes).expect("utf8");
    let mtl_bytes = out.mtl_bytes.expect("mtl produced");
    let mtl_text = String::from_utf8(mtl_bytes).expect("utf8");

    let newmtls: Vec<&str> = mtl_text
        .lines()
        .filter_map(|l| l.strip_prefix("newmtl "))
        .collect();
    assert_eq!(newmtls, vec!["mat_0", "mat_1"]);
    assert!(mtl_text.contains("Kd 1 0 0\n"));
    assert!(mtl_text.contains("Kd 0 0 1\n"));

    assert!(obj_text.contains("mtllib scene.mtl\n"));
    let usemtls: Vec<&str> = obj_text
        .lines()
        .filter_map(|l| l.strip_prefix("usemtl "))
        .collect();
    assert_eq!(usemtls, vec!["mat_0", "mat_1", "mat_0"]);
    for mat in usemtls {
        assert!(newmtls.contains(&mat));
    }
}

#[test]
fn nurbs_mode_writes_exact_control_points_weights_and_knots() {
    let curve = rational_quarter_circle_curve();
    let patch = exact_bicubic_patch(false);
    let objects = vec![
        ExportObject {
            name: Some("Arc".into()),
            layer: Some("Curves".into()),
            color: None,
            geometry: ExportGeometry::NurbsCurve(curve),
        },
        ExportObject {
            name: Some("Patch".into()),
            layer: Some("Surfaces".into()),
            color: None,
            geometry: ExportGeometry::NurbsSurface(patch),
        },
    ];
    let opts = ObjExportOptions {
        geometry_mode: GeometryMode::Nurbs,
        export_mtl: false,
        significant_digits: 8,
        ..ObjExportOptions::default()
    };
    let out = export_obj(&objects, &opts).expect("nurbs export succeeds");
    assert_eq!(out.stats.nurbs_curve_count, 1);
    assert_eq!(out.stats.nurbs_surface_count, 1);
    assert_eq!(out.stats.face_count, 0);

    let text = String::from_utf8(out.obj_bytes).expect("utf8");
    // Rational curve checks
    assert!(text.contains("cstype rat bspline\n"));
    assert!(text.contains("deg 2\n"));
    assert!(text.contains("v 1 1 0 0.70710678\n"));
    assert!(text.contains("curv 0 1 1 2 3\n"));
    assert!(text.contains("parm u 0 0 0 1 1 1\n"));
    // Non-rational surface checks
    assert!(text.contains("cstype bspline\n"));
    assert!(text.contains("deg 3 3\n"));
    assert!(text.contains("surf 0 1 0 1 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19\n"));
    assert!(text.contains("parm u 0 0 0 0 1 1 1 1\n"));
    assert!(text.contains("parm v 0 0 0 0 1 1 1 1\n"));
    assert!(text.contains("end\n"));
    // Never emits mesh faces for exact NURBS
    assert!(!text.lines().any(|l| l.starts_with("f ")));
}

#[test]
fn mesh_mode_tessellates_nurbs_surface_within_chordal_tolerance() {
    let patch = exact_bicubic_patch(false);
    let obj = ExportObject {
        name: Some("Patch".into()),
        layer: None,
        color: None,
        geometry: ExportGeometry::NurbsSurface(patch),
    };
    let coarse = export_obj(
        std::slice::from_ref(&obj),
        &ObjExportOptions {
            geometry_mode: GeometryMode::Mesh,
            mesh_tolerance: 0.25,
            mesh_angle_deg: 45.0,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("coarse tessellation");
    let fine = export_obj(
        &[obj],
        &ObjExportOptions {
            geometry_mode: GeometryMode::Mesh,
            mesh_tolerance: 0.002,
            mesh_angle_deg: 5.0,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("fine tessellation");
    assert!(fine.stats.face_count > coarse.stats.face_count);
    assert!(fine.stats.vertex_count > coarse.stats.vertex_count);
    let fine_text = String::from_utf8(fine.obj_bytes).expect("utf8");
    assert!(!fine_text.contains("surf "));
    assert!(fine_text.lines().any(|l| l.starts_with("f ")));
}

#[test]
fn trim_mode_curves_vs_polylines_controls_trim_encoding() {
    let patch = exact_bicubic_patch(true);
    let obj = ExportObject {
        name: Some("Trimmed".into()),
        layer: None,
        color: None,
        geometry: ExportGeometry::NurbsSurface(patch),
    };

    let curves_out = export_obj(
        std::slice::from_ref(&obj),
        &ObjExportOptions {
            geometry_mode: GeometryMode::Nurbs,
            trim_mode: TrimMode::Curves,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("trim curves export");
    let curves_text = String::from_utf8(curves_out.obj_bytes).expect("utf8");
    assert!(curves_text.contains("deg 2\ncurv2 1 2 3 4 5\n"));
    assert!(curves_text.contains("trim 0 1 1\n"));

    let poly_out = export_obj(
        &[obj],
        &ObjExportOptions {
            geometry_mode: GeometryMode::Nurbs,
            trim_mode: TrimMode::Polylines,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("trim polylines export");
    let poly_text = String::from_utf8(poly_out.obj_bytes).expect("utf8");
    assert!(poly_text.contains("deg 1\ncurv2 "));
    assert!(poly_text.contains("trim 0 "));
}

#[test]
fn line_endings_naming_mode_polyline_style_and_weld_vertices_work_as_specified() {
    let cube_obj = ExportObject {
        name: Some("CubeObj".into()),
        layer: Some("LayerA".into()),
        color: None,
        geometry: ExportGeometry::Mesh(unit_cube_unwelded()),
    };

    // Welded vs unwelded vertex count
    let welded = export_obj(
        std::slice::from_ref(&cube_obj),
        &ObjExportOptions {
            weld_vertices: true,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("welded");
    let unwelded = export_obj(
        std::slice::from_ref(&cube_obj),
        &ObjExportOptions {
            weld_vertices: false,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("unwelded");
    assert_eq!(welded.stats.vertex_count, 8);
    assert_eq!(unwelded.stats.vertex_count, 24);
    assert_eq!(welded.stats.face_count, 6);
    assert_eq!(unwelded.stats.face_count, 6);

    // CrLf + NamingMode variants
    for (mode, expect_o, expect_g) in [
        (NamingMode::ObjectNames, true, false),
        (NamingMode::LayerNames, false, true),
        (NamingMode::Both, true, true),
        (NamingMode::None, false, false),
    ] {
        let out = export_obj(
            std::slice::from_ref(&cube_obj),
            &ObjExportOptions {
                line_endings: LineEndings::CrLf,
                naming_mode: mode,
                export_mtl: true,
                ..ObjExportOptions::default()
            },
        )
        .expect("naming mode");
        let text = String::from_utf8(out.obj_bytes).expect("utf8");
        assert!(text.contains("\r\n"));
        assert!(!text.replace("\r\n", "").contains('\n'));
        assert_eq!(text.contains("o CubeObj\r\n"), expect_o);
        assert_eq!(text.contains("g LayerA\r\n"), expect_g);
        let mtl = String::from_utf8(out.mtl_bytes.expect("mtl")).expect("utf8");
        assert!(mtl.contains("\r\n"));
    }

    // PolylineStyle Line vs Curve
    let poly_obj = ExportObject {
        name: Some("Poly".into()),
        layer: None,
        color: None,
        geometry: ExportGeometry::Polyline(PolylineData {
            points: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
            closed: true,
        }),
    };
    let line_out = export_obj(
        std::slice::from_ref(&poly_obj),
        &ObjExportOptions {
            polyline_style: PolylineStyle::Line,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("polyline as l");
    let line_text = String::from_utf8(line_out.obj_bytes).expect("utf8");
    assert!(line_text.contains("l 1 2 3 1\n"));

    let curve_out = export_obj(
        &[poly_obj],
        &ObjExportOptions {
            polyline_style: PolylineStyle::Curve,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("polyline as curv");
    let curve_text = String::from_utf8(curve_out.obj_bytes).expect("utf8");
    assert!(curve_text.contains("cstype bspline\ndeg 1\ncurv 0 3 1 2 3 1\n"));
}

#[test]
fn validation_refuses_empty_nonfinite_and_invalid_options() {
    assert_eq!(
        export_obj(&[], &ObjExportOptions::default()),
        Err(ObjExportError::EmptyInput)
    );
    let expanded = expand_opennurbs_knots(2, 3, &[0.0, 0.0, 1.0, 1.0]).expect("expand");
    assert_eq!(expanded, vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);

    let bad_opts = ObjExportOptions {
        significant_digits: 0,
        ..ObjExportOptions::default()
    };
    let valid_obj = ExportObject {
        name: None,
        layer: None,
        color: None,
        geometry: ExportGeometry::Polyline(PolylineData {
            points: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
            closed: false,
        }),
    };
    assert!(matches!(
        export_obj(std::slice::from_ref(&valid_obj), &bad_opts),
        Err(ObjExportError::InvalidOptions(_))
    ));

    let bad_geom = ExportObject {
        name: None,
        layer: None,
        color: None,
        geometry: ExportGeometry::Polyline(PolylineData {
            points: vec![[0.0, f64::NAN, 0.0], [1.0, 0.0, 0.0]],
            closed: false,
        }),
    };
    assert!(matches!(
        export_obj(&[bad_geom], &ObjExportOptions::default()),
        Err(ObjExportError::InvalidGeometry(_))
    ));

    // Reject .obj extension or path traversal in mtl_filename
    let bad_mtl = ObjExportOptions {
        mtl_filename: Some("scene.obj".into()),
        ..ObjExportOptions::default()
    };
    assert!(matches!(
        export_obj(std::slice::from_ref(&valid_obj), &bad_mtl),
        Err(ObjExportError::InvalidOptions(_))
    ));
}

#[test]
fn tiny_and_large_parameter_domains_and_nonrational_weights_are_accurate() {
    // 1. Tiny domain [0, 1e-16] keeps both endpoints and evaluates both ends accurately.
    let tiny_curve = ExportObject {
        name: Some("Tiny".into()),
        layer: None,
        color: None,
        geometry: ExportGeometry::NurbsCurve(NurbsCurveData {
            degree: 1,
            rational: false,
            control_points: vec![[0.0, 0.0, 0.0, 1.0], [2.0, 0.0, 0.0, 1.0]],
            knots: vec![0.0, 0.0, 1e-16, 1e-16],
            domain: [0.0, 1e-16],
        }),
    };
    let out = export_obj(
        &[tiny_curve],
        &ObjExportOptions {
            geometry_mode: GeometryMode::Mesh,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("tiny curve mesh");
    let text = String::from_utf8(out.obj_bytes).expect("utf8");
    assert!(text.contains("v 0 0 0\n"));
    assert!(text.contains("v 2 0 0\n"));
    assert!(text.contains("l 1 2\n"));

    // 2. Large parameter interval [1_000_000, 1_000_001] preserves distinct knots/domain at sig_digits=6.
    let large_domain_curve = ExportObject {
        name: Some("LargeParam".into()),
        layer: None,
        color: None,
        geometry: ExportGeometry::NurbsCurve(NurbsCurveData {
            degree: 1,
            rational: false,
            control_points: vec![[0.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0, 1.0]],
            knots: vec![1_000_000.0, 1_000_000.0, 1_000_001.0, 1_000_001.0],
            domain: [1_000_000.0, 1_000_001.0],
        }),
    };
    let nurbs_out = export_obj(
        &[large_domain_curve],
        &ObjExportOptions {
            geometry_mode: GeometryMode::Nurbs,
            significant_digits: 6,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("large param nurbs");
    let nurbs_text = String::from_utf8(nurbs_out.obj_bytes).expect("utf8");
    assert!(nurbs_text.contains("curv 1000000 1000001 1 2\n"));
    assert!(nurbs_text.contains("parm u 1000000 1000000 1000001 1000001\n"));

    // 3. Non-rational curve ignores stored non-unit weights in Mesh evaluation.
    let non_rat = ExportObject {
        name: Some("NonRat".into()),
        layer: None,
        color: None,
        geometry: ExportGeometry::NurbsCurve(NurbsCurveData {
            degree: 2,
            rational: false,
            control_points: vec![
                [0.0, 0.0, 0.0, 1.0],
                [1.0, 2.0, 0.0, 3.0],
                [2.0, 0.0, 0.0, 1.0],
            ],
            knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            domain: [0.0, 1.0],
        }),
    };
    let mesh_out = export_obj(
        &[non_rat],
        &ObjExportOptions {
            geometry_mode: GeometryMode::Mesh,
            mesh_tolerance: 10.0,
            mesh_angle_deg: 180.0,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("non-rational mesh");
    let mesh_text = String::from_utf8(mesh_out.obj_bytes).expect("utf8");
    // Midpoint at u=0.5 of quadratic (0,0),(1,2),(2,0) with unit weights is (1,1,0), NOT (1,1.5,0).
    assert!(!mesh_text.contains("1.5"));
}

#[test]
fn saddle_patch_small_interior_trim_hole_directive_and_budget_checks() {
    // 1. Bilinear saddle S(u,v) = (u, v, u*v) has straight axis chords but curved diagonal -> must refine.
    let saddle = ExportObject {
        name: Some("Saddle".into()),
        layer: None,
        color: None,
        geometry: ExportGeometry::NurbsSurface(NurbsSurfaceData {
            degree_u: 1,
            degree_v: 1,
            rational: false,
            cv_count_u: 2,
            cv_count_v: 2,
            control_points: vec![
                [0.0, 0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0, 1.0],
                [1.0, 1.0, 1.0, 1.0],
            ],
            knots_u: vec![0.0, 0.0, 1.0, 1.0],
            knots_v: vec![0.0, 0.0, 1.0, 1.0],
            domain_u: [0.0, 1.0],
            domain_v: [0.0, 1.0],
            trim_loops: Vec::new(),
        }),
    };
    let saddle_out = export_obj(
        &[saddle],
        &ObjExportOptions {
            geometry_mode: GeometryMode::Mesh,
            mesh_tolerance: 0.01,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("saddle tessellation");
    assert!(
        saddle_out.stats.face_count > 2,
        "saddle patch must refine beyond 1 cell (2 tris), got {}",
        saddle_out.stats.face_count
    );

    // 2. Small interior trim [0.45, 0.55]^2 on a single planar cell must produce faces in Mesh mode,
    //    and outer + hole loop must emit `trim` + `hole` in Nurbs mode.
    let trimmed_planar = ExportObject {
        name: Some("SmallTrim".into()),
        layer: None,
        color: None,
        geometry: ExportGeometry::NurbsSurface(NurbsSurfaceData {
            degree_u: 1,
            degree_v: 1,
            rational: false,
            cv_count_u: 2,
            cv_count_v: 2,
            control_points: vec![
                [0.0, 0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0, 1.0],
                [1.0, 1.0, 0.0, 1.0],
            ],
            knots_u: vec![0.0, 0.0, 1.0, 1.0],
            knots_v: vec![0.0, 0.0, 1.0, 1.0],
            domain_u: [0.0, 1.0],
            domain_v: [0.0, 1.0],
            trim_loops: vec![
                TrimLoopData::outer(vec![TrimCurveData::Polyline2d(vec![
                    [0.45, 0.45],
                    [0.55, 0.45],
                    [0.55, 0.55],
                    [0.45, 0.55],
                    [0.45, 0.45],
                ])]),
                TrimLoopData::hole(vec![TrimCurveData::Polyline2d(vec![
                    [0.48, 0.48],
                    [0.52, 0.48],
                    [0.52, 0.52],
                    [0.48, 0.52],
                    [0.48, 0.48],
                ])]),
            ],
        }),
    };
    let mesh_trim = export_obj(
        std::slice::from_ref(&trimmed_planar),
        &ObjExportOptions {
            geometry_mode: GeometryMode::Mesh,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("trimmed planar mesh");
    assert!(
        mesh_trim.stats.face_count > 0,
        "interior trim must emit faces"
    );

    let nurbs_trim = export_obj(
        &[trimmed_planar],
        &ObjExportOptions {
            geometry_mode: GeometryMode::Nurbs,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("trimmed planar nurbs");
    let nurbs_trim_text = String::from_utf8(nurbs_trim.obj_bytes).expect("utf8");
    assert!(nurbs_trim_text.contains("trim 0 4 1\n"));
    assert!(nurbs_trim_text.contains("hole 0 4 2\n"));

    // 3. Seed count above MAX_TESS_STEPS_PER_AXIS returns LimitExceeded.
    let n_cvs = MAX_TESS_STEPS_PER_AXIS + 4;
    let mut knots_u = vec![0.0, 0.0];
    for i in 1..(n_cvs - 1) {
        knots_u.push(i as f64);
    }
    let max_u = (n_cvs - 1) as f64;
    knots_u.push(max_u);
    knots_u.push(max_u);
    let mut cps = Vec::with_capacity(n_cvs * 2);
    for v in 0..2 {
        for u in 0..n_cvs {
            cps.push([u as f64, v as f64, 0.0, 1.0]);
        }
    }
    let dense_surf = ExportObject {
        name: None,
        layer: None,
        color: None,
        geometry: ExportGeometry::NurbsSurface(NurbsSurfaceData {
            degree_u: 1,
            degree_v: 1,
            rational: false,
            cv_count_u: n_cvs,
            cv_count_v: 2,
            control_points: cps,
            knots_u,
            knots_v: vec![0.0, 0.0, 1.0, 1.0],
            domain_u: [0.0, max_u],
            domain_v: [0.0, 1.0],
            trim_loops: Vec::new(),
        }),
    };
    assert!(matches!(
        export_obj(
            std::slice::from_ref(&dense_surf),
            &ObjExportOptions {
                geometry_mode: GeometryMode::Mesh,
                export_mtl: false,
                ..ObjExportOptions::default()
            }
        ),
        Err(ObjExportError::LimitExceeded(_))
    ));

    // 4. Payload budget enforcement fails early.
    let cube = ExportObject {
        name: Some("Cube".into()),
        layer: None,
        color: None,
        geometry: ExportGeometry::Mesh(unit_cube_shared()),
    };
    assert!(matches!(
        export_obj_with_budget(&[cube], &ObjExportOptions::default(), Some(32)),
        Err(ObjExportError::LimitExceeded(_))
    ));
}

#[test]
fn degree5_bump_small_scale_weights_trapezoid_and_hole_only_surface_work_accurately() {
    // 1. Degree-5 Bezier span with zeros at 0, 0.25, 0.5, 0.75, 1.0 and peak > 3 at t=0.125:
    //    must subdivide rather than accepting a single straight segment.
    let mut bernstein_y = [0.0_f64; 6];
    // Evaluate 1024 * t * (t - 0.25) * (t - 0.5) * (t - 0.75) * (t - 1.0) at 6 Chebyshev/uniform nodes
    // and convert via exact degree-5 Bezier control points:
    // p(t) = 1024*t^5 - 2560*t^4 + 2240*t^3 - 800*t^2 + 96*t
    // In Bernstein basis of degree 5: c_k = sum_{j=0}^k C(k,j)/C(5,j) * a_j
    // a = [0, 96, -800, 2240, -2560, 1024]
    let a = [0.0, 96.0, -800.0, 2240.0, -2560.0, 1024.0];
    for (k, slot) in bernstein_y.iter_mut().enumerate() {
        let mut sum = 0.0;
        let mut c_kj = 1.0;
        let mut c_5j = 1.0;
        for (j, &aj) in a.iter().enumerate().take(k + 1) {
            if j > 0 {
                c_kj *= (k + 1 - j) as f64 / j as f64;
                c_5j *= (6 - j) as f64 / j as f64;
            }
            sum += (c_kj / c_5j) * aj;
        }
        *slot = sum;
    }
    let degree5_curve = ExportObject {
        name: Some("Deg5Bump".into()),
        layer: None,
        color: None,
        geometry: ExportGeometry::NurbsCurve(NurbsCurveData {
            degree: 5,
            rational: false,
            control_points: (0..6)
                .map(|i| [i as f64 / 5.0, bernstein_y[i], 0.0, 1.0])
                .collect(),
            knots: vec![0.0; 6].into_iter().chain(vec![1.0; 6]).collect(),
            domain: [0.0, 1.0],
        }),
    };
    let bump_out = export_obj(
        &[degree5_curve],
        &ObjExportOptions {
            geometry_mode: GeometryMode::Mesh,
            mesh_tolerance: 0.01,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("degree5 curve mesh");
    assert!(
        bump_out.stats.vertex_count > 10,
        "degree-5 bump curve must subdivide, got {} vertices",
        bump_out.stats.vertex_count
    );

    // 2. Small common weight scale [1e-16, 1e-16] evaluates identically to [1, 1].
    let small_weight_line = ExportObject {
        name: Some("SmallW".into()),
        layer: None,
        color: None,
        geometry: ExportGeometry::NurbsCurve(NurbsCurveData {
            degree: 1,
            rational: true,
            control_points: vec![[0.0, 0.0, 0.0, 1e-16], [3.0, 0.0, 0.0, 1e-16]],
            knots: vec![0.0, 0.0, 1.0, 1.0],
            domain: [0.0, 1.0],
        }),
    };
    let sw_out = export_obj(
        &[small_weight_line],
        &ObjExportOptions {
            geometry_mode: GeometryMode::Mesh,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("small common weight scale");
    let sw_text = String::from_utf8(sw_out.obj_bytes).expect("utf8");
    assert!(sw_text.contains("v 3 0 0\n"));

    // 3. Flat bilinear trapezoid is NOT over-subdivided.
    let trapezoid = ExportObject {
        name: Some("Trap".into()),
        layer: None,
        color: None,
        geometry: ExportGeometry::NurbsSurface(NurbsSurfaceData {
            degree_u: 1,
            degree_v: 1,
            rational: false,
            cv_count_u: 2,
            cv_count_v: 2,
            control_points: vec![
                [0.0, 0.0, 0.0, 1.0],
                [10.0, 0.0, 0.0, 1.0],
                [0.0, 10.0, 0.0, 1.0],
                [5.0, 10.0, 0.0, 1.0],
            ],
            knots_u: vec![0.0, 0.0, 1.0, 1.0],
            knots_v: vec![0.0, 0.0, 1.0, 1.0],
            domain_u: [0.0, 1.0],
            domain_v: [0.0, 1.0],
            trim_loops: Vec::new(),
        }),
    };
    let trap_out = export_obj(
        &[trapezoid],
        &ObjExportOptions {
            geometry_mode: GeometryMode::Mesh,
            mesh_tolerance: 0.0001,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("flat trapezoid");
    assert_eq!(trap_out.stats.face_count, 2);

    // 4. Unit patch with ONLY a hole loop retains exterior domain and omits hole interior,
    //    and tiny outer trim [0.5001, 0.501]^2 is NOT dropped.
    let hole_only = ExportObject {
        name: Some("HoleOnly".into()),
        layer: None,
        color: None,
        geometry: ExportGeometry::NurbsSurface(NurbsSurfaceData {
            degree_u: 1,
            degree_v: 1,
            rational: false,
            cv_count_u: 2,
            cv_count_v: 2,
            control_points: vec![
                [0.0, 0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0, 1.0],
                [1.0, 1.0, 0.0, 1.0],
            ],
            knots_u: vec![0.0, 0.0, 1.0, 1.0],
            knots_v: vec![0.0, 0.0, 1.0, 1.0],
            domain_u: [0.0, 1.0],
            domain_v: [0.0, 1.0],
            trim_loops: vec![TrimLoopData::hole(vec![TrimCurveData::Polyline2d(vec![
                [0.25, 0.25],
                [0.75, 0.25],
                [0.75, 0.75],
                [0.25, 0.75],
                [0.25, 0.25],
            ])])],
        }),
    };
    let hole_out = export_obj(
        &[hole_only],
        &ObjExportOptions {
            geometry_mode: GeometryMode::Mesh,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("hole-only surface");
    assert!(hole_out.stats.face_count >= 4);

    let tiny_trim = ExportObject {
        name: Some("TinyTrim".into()),
        layer: None,
        color: None,
        geometry: ExportGeometry::NurbsSurface(NurbsSurfaceData {
            degree_u: 1,
            degree_v: 1,
            rational: false,
            cv_count_u: 2,
            cv_count_v: 2,
            control_points: vec![
                [0.0, 0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0, 1.0],
                [1.0, 1.0, 0.0, 1.0],
            ],
            knots_u: vec![0.0, 0.0, 1.0, 1.0],
            knots_v: vec![0.0, 0.0, 1.0, 1.0],
            domain_u: [0.0, 1.0],
            domain_v: [0.0, 1.0],
            trim_loops: vec![TrimLoopData::outer(vec![TrimCurveData::Polyline2d(vec![
                [0.5001, 0.5001],
                [0.501, 0.5001],
                [0.501, 0.501],
                [0.5001, 0.501],
                [0.5001, 0.5001],
            ])])],
        }),
    };
    let tiny_trim_out = export_obj(
        &[tiny_trim],
        &ObjExportOptions {
            geometry_mode: GeometryMode::Mesh,
            export_mtl: false,
            ..ObjExportOptions::default()
        },
    )
    .expect("tiny trim resolved");
    assert!(tiny_trim_out.stats.face_count > 0);

    // 5. Colored object followed by uncolored object resets material to default_mat.
    let red = ExportObject {
        name: Some("Red".into()),
        layer: None,
        color: Some(ObjColor::from_rgb_u8(255, 0, 0)),
        geometry: ExportGeometry::Mesh(unit_cube_shared()),
    };
    let uncolored = ExportObject {
        name: Some("Plain".into()),
        layer: None,
        color: None,
        geometry: ExportGeometry::Mesh(unit_cube_shared()),
    };
    let mixed = export_obj(
        &[red, uncolored],
        &ObjExportOptions {
            export_mtl: true,
            ..ObjExportOptions::default()
        },
    )
    .expect("mixed mtl");
    let mixed_obj = String::from_utf8(mixed.obj_bytes).expect("utf8");
    let mixed_mtl = String::from_utf8(mixed.mtl_bytes.expect("mtl")).expect("utf8");
    assert!(mixed_obj.contains("usemtl mat_0\n"));
    assert!(mixed_obj.contains("usemtl default_mat\n"));
    assert!(mixed_mtl.contains("newmtl default_mat\n"));
}
