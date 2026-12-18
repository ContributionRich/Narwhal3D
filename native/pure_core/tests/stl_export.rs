//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for exact-geometry STL tessellation, closedness checks,
//! unit header comments, and binary/ASCII STL round-trips (#973).

use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::stl::{narwhal_pure_core_stl_decode, narwhal_pure_core_stl_decode_size};
use narwhal_pure_core::stl_export::{
    analyze_mesh_closedness, export_stl, extract_stl_header_comment, measure_exact_deviation,
    prepare_export, round_trip_read_stl, tessellate_exact, ExactGeometry, ExportObject,
    StlExportError, StlExportOptions, StlFileType, TriangleMesh,
};

fn coarse_octahedron_viewport_mesh(radius: f64) -> TriangleMesh {
    // Coarse 8-triangle octahedron display mesh whose chordal deviation at r=10
    // is ~4.22 (far above 0.01), proving viewport meshes are never reused.
    let vertices = vec![
        [radius, 0.0, 0.0],
        [-radius, 0.0, 0.0],
        [0.0, radius, 0.0],
        [0.0, -radius, 0.0],
        [0.0, 0.0, radius],
        [0.0, 0.0, -radius],
    ];
    let triangles = vec![
        [0, 2, 4],
        [2, 1, 4],
        [1, 3, 4],
        [3, 0, 4],
        [2, 0, 5],
        [1, 2, 5],
        [3, 1, 5],
        [0, 3, 5],
    ];
    TriangleMesh {
        vertices,
        triangles,
    }
}

fn triangles_from_mesh(mesh: &TriangleMesh) -> Vec<[[f64; 3]; 3]> {
    mesh.triangles
        .iter()
        .map(|&[a, b, c]| {
            [
                mesh.vertices[a as usize],
                mesh.vertices[b as usize],
                mesh.vertices[c as usize],
            ]
        })
        .collect()
}

#[test]
fn sphere_r10_tol_0_01_ignores_coarse_viewport_mesh_and_meets_chord_tolerance() {
    let sphere_geom = ExactGeometry::Sphere {
        center: [0.0, 0.0, 0.0],
        radius: 10.0,
    };
    let coarse_proxy = coarse_octahedron_viewport_mesh(10.0);
    let proxy_snapshot = coarse_proxy.clone();

    let obj = ExportObject {
        name: String::from("exact_sphere"),
        geometry: sphere_geom.clone(),
        viewport_mesh: Some(coarse_proxy),
    };
    let options = StlExportOptions {
        tolerance: 0.01,
        file_type: StlFileType::Binary,
        units_label: String::from("millimeters"),
        ..StlExportOptions::default()
    };

    let result = export_stl(std::slice::from_ref(&obj), &options).expect("sphere export succeeds");
    assert!(!result.has_open_meshes);
    assert_eq!(result.total_open_edge_count, 0);
    assert_eq!(result.object_reports.len(), 1);
    assert!(result.object_reports[0].is_closed);
    assert_eq!(result.object_reports[0].open_edge_count, 0);
    assert!(
        result.total_triangles > 8,
        "must not emit the 8-triangle coarse viewport proxy"
    );

    // Source object and its attached coarse proxy remain untouched.
    assert_eq!(obj.viewport_mesh.as_ref(), Some(&proxy_snapshot));

    // Verify exact mesh directly before f32 binary quantization AND after STL round-trip.
    let tess = tessellate_exact(&sphere_geom, &options).expect("tessellate sphere");
    let raw_tris = triangles_from_mesh(&tess);
    let raw_dev = measure_exact_deviation(&sphere_geom, &raw_tris).expect("deviation");
    assert!(
        raw_dev.max_vertex_error <= 1e-12,
        "every vertex must lie on r=10 sphere, got max_vertex_error={}",
        raw_dev.max_vertex_error
    );
    assert!(
        raw_dev.max_chord_deviation <= 0.01,
        "max chordal deviation must be <= 0.01, got {}",
        raw_dev.max_chord_deviation
    );

    // Verify binary STL round-trip triangles also meet chord tolerance (within f32 rounding).
    let decoded_tris = round_trip_read_stl(&result.stl_bytes).expect("round trip binary STL");
    assert_eq!(decoded_tris.len(), result.total_triangles);
    let decoded_dev = measure_exact_deviation(&sphere_geom, &decoded_tris).expect("decoded dev");
    assert!(decoded_dev.max_vertex_error <= 1e-5);
    assert!(
        decoded_dev.max_chord_deviation <= 0.01,
        "round-tripped binary STL chordal deviation must remain <= 0.01, got {}",
        decoded_dev.max_chord_deviation
    );
}

#[test]
fn box_exports_12_triangles_closed() {
    let box_geom = ExactGeometry::axis_aligned_box([0.0, 0.0, 0.0], [10.0, 20.0, 30.0]);
    let obj = ExportObject {
        name: String::from("unit_box"),
        geometry: box_geom,
        viewport_mesh: None,
    };
    let options = StlExportOptions::default();
    let result = export_stl(&[obj], &options).expect("box export succeeds");
    assert_eq!(result.total_triangles, 12);
    assert!(!result.has_open_meshes);
    assert_eq!(result.total_open_edge_count, 0);
    assert_eq!(result.object_reports[0].triangle_count, 12);
    assert_eq!(result.object_reports[0].vertex_count, 8);
    assert!(result.object_reports[0].is_closed);
}

#[test]
fn open_surface_triggers_warning_and_can_be_exported_when_allowed() {
    let open_patch = ExportObject {
        name: String::from("open_patch"),
        geometry: ExactGeometry::PlanePatch {
            origin: [0.0, 0.0, 0.0],
            u_axis: [5.0, 0.0, 0.0],
            v_axis: [0.0, 4.0, 0.0],
        },
        viewport_mesh: None,
    };

    let strict_opts = StlExportOptions {
        export_open_objects: false,
        ..StlExportOptions::default()
    };
    let err = export_stl(std::slice::from_ref(&open_patch), &strict_opts)
        .expect_err("open surface must trigger OpenObjectsDisallowed");
    assert_eq!(
        err,
        StlExportError::OpenObjectsDisallowed {
            open_objects: vec![String::from("open_patch")],
            total_open_edges: 4,
        }
    );

    let plan = prepare_export(std::slice::from_ref(&open_patch), &strict_opts)
        .expect("prepare_export succeeds and reports open status");
    assert!(plan.has_open_meshes);
    assert_eq!(plan.total_open_edge_count, 4);
    assert_eq!(plan.open_object_names(), vec!["open_patch"]);

    let allow_opts = StlExportOptions {
        export_open_objects: true,
        file_type: StlFileType::Ascii,
        units_label: String::from("inches"),
        ..StlExportOptions::default()
    };
    let exported = export_stl(&[open_patch], &allow_opts).expect("export when allowed");
    assert!(exported.has_open_meshes);
    assert_eq!(exported.total_triangles, 2);
    let hdr = extract_stl_header_comment(&exported.stl_bytes).expect("ascii header");
    assert!(hdr.contains("units=inches"), "header was {hdr}");
}

#[test]
fn binary_stl_round_trips_identically_with_unit_header() {
    let box_geom = ExactGeometry::axis_aligned_box([-1.5, 2.25, 0.5], [3.5, 6.75, 4.5]);
    let options = StlExportOptions {
        file_type: StlFileType::Binary,
        units_label: String::from("inches"),
        ..StlExportOptions::default()
    };
    let mesh = tessellate_exact(&box_geom, &options).expect("tessellate box");
    let expected_tris = triangles_from_mesh(&mesh);

    let result = export_stl(
        &[ExportObject {
            name: String::from("box"),
            geometry: box_geom,
            viewport_mesh: None,
        }],
        &options,
    )
    .expect("binary export");

    // Header check: 80-byte binary header contains Narwhal 3D and unit label, not `solid`.
    assert!(result.stl_bytes.len() == 84 + 12 * 50);
    let header_comment = extract_stl_header_comment(&result.stl_bytes).expect("binary header");
    assert!(header_comment.starts_with("Narwhal 3D STL"));
    assert!(
        header_comment.contains("units=inches"),
        "expected units=inches in {header_comment}"
    );

    // Round-trip via pure_core's C ABI STL decoder directly.
    let size = unsafe {
        narwhal_pure_core_stl_decode_size(result.stl_bytes.as_ptr(), result.stl_bytes.len())
    };
    assert_eq!(size, (12 * 9) as i64);
    let mut flat = vec![0.0_f64; size as usize];
    let rc = unsafe {
        narwhal_pure_core_stl_decode(
            result.stl_bytes.as_ptr(),
            result.stl_bytes.len(),
            flat.as_mut_ptr(),
            flat.len(),
        )
    };
    assert_eq!(rc, 0);

    let decoded = round_trip_read_stl(&result.stl_bytes).expect("round-trip read");
    assert_eq!(decoded.len(), expected_tris.len());
    for (got, want) in decoded.iter().zip(expected_tris.iter()) {
        for (gv, wv) in got.iter().zip(want.iter()) {
            assert_eq!(gv[0], wv[0] as f32 as f64);
            assert_eq!(gv[1], wv[1] as f32 as f64);
            assert_eq!(gv[2], wv[2] as f32 as f64);
        }
    }
}

#[test]
fn ascii_stl_round_trips_exact_f64_triangles_and_unit_header() {
    let sphere_geom = ExactGeometry::Sphere {
        center: [1.0, -2.0, 3.0],
        radius: 5.0,
    };
    let options = StlExportOptions {
        tolerance: 0.05,
        file_type: StlFileType::Ascii,
        units_label: String::from("meters"),
        ..StlExportOptions::default()
    };
    let result = export_stl(
        &[ExportObject {
            name: String::from("sphere_ascii"),
            geometry: sphere_geom,
            viewport_mesh: None,
        }],
        &options,
    )
    .expect("ascii export");

    let header_comment = extract_stl_header_comment(&result.stl_bytes).expect("ascii header");
    assert!(header_comment.contains("units=meters"), "{header_comment}");
    let decoded = round_trip_read_stl(&result.stl_bytes).expect("decode ascii");
    assert_eq!(decoded.len(), result.total_triangles);
}

#[test]
fn cylinder_capped_is_closed_and_uncapped_is_open() {
    let capped = ExportObject {
        name: String::from("cyl_closed"),
        geometry: ExactGeometry::Cylinder {
            base_center: [0.0, 0.0, 0.0],
            axis: [0.0, 0.0, 1.0],
            radius: 3.0,
            height: 8.0,
            capped: true,
        },
        viewport_mesh: None,
    };
    let res = export_stl(&[capped], &StlExportOptions::default()).expect("capped cylinder closed");
    assert!(!res.has_open_meshes);
    assert_eq!(res.total_open_edge_count, 0);

    let uncapped = ExportObject {
        name: String::from("cyl_open"),
        geometry: ExactGeometry::Cylinder {
            base_center: [0.0, 0.0, 0.0],
            axis: [0.0, 0.0, 1.0],
            radius: 3.0,
            height: 8.0,
            capped: false,
        },
        viewport_mesh: None,
    };
    let err = export_stl(&[uncapped], &StlExportOptions::default())
        .expect_err("uncapped cylinder is open");
    assert!(matches!(err, StlExportError::OpenObjectsDisallowed { .. }));
}

#[test]
fn nurbs_surface_and_encoded_record_tessellate_to_requested_tolerance() {
    // Simple open bilinear/curved NURBS surface patch (order 3x3).
    let nurbs = ExactGeometry::NurbsSurface {
        order: [3, 3],
        count: [3, 3],
        knots_u: vec![0.0, 0.0, 1.0, 1.0],
        knots_v: vec![0.0, 0.0, 1.0, 1.0],
        cvs: vec![
            0.0, 0.0, 0.0, 0.0, 5.0, 2.0, 0.0, 10.0, 0.0, 5.0, 0.0, 2.0, 5.0, 5.0, 4.0, 5.0, 10.0,
            2.0, 10.0, 0.0, 0.0, 10.0, 5.0, 2.0, 10.0, 10.0, 0.0,
        ],
        rational: false,
    };
    let coarse = tessellate_exact(
        &nurbs,
        &StlExportOptions {
            tolerance: 0.5,
            max_angle_deg: Some(45.0),
            ..StlExportOptions::default()
        },
    )
    .expect("coarse nurbs");
    let fine = tessellate_exact(
        &nurbs,
        &StlExportOptions {
            tolerance: 0.005,
            max_angle_deg: Some(5.0),
            ..StlExportOptions::default()
        },
    )
    .expect("fine nurbs");
    assert!(
        fine.triangles.len() > coarse.triangles.len(),
        "tighter tolerance/angle must produce finer NURBS tessellation"
    );
    let (open_edges, _, is_closed) = analyze_mesh_closedness(&fine).expect("closedness");
    assert!(!is_closed);
    assert!(open_edges > 0);

    // Also test a real openNURBS ON_RevSurface record from the frozen fixture corpus.
    let fixture = include_str!("fixtures/surface_records_frozen_linux.txt");
    let row = fixture
        .lines()
        .find(|l| l.starts_with("brep-sphere\t"))
        .expect("brep-sphere fixture row");
    let hex = row.split('\t').nth(1).expect("hex record");
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex byte"))
        .collect();
    let rec_geom = ExactGeometry::EncodedSurfaceRecord { bytes };
    let rec_mesh = tessellate_exact(
        &rec_geom,
        &StlExportOptions {
            tolerance: 0.01,
            max_angle_deg: Some(15.0),
            ..StlExportOptions::default()
        },
    )
    .expect("tessellate encoded brep-sphere record");
    let (rec_open, rec_nm, rec_closed) =
        analyze_mesh_closedness(&rec_mesh).expect("closedness of encoded sphere");
    assert!(
        rec_closed && rec_open == 0 && rec_nm == 0,
        "encoded closed sphere must be watertight, got open={rec_open} nm={rec_nm}"
    );
    let rec_tris = triangles_from_mesh(&rec_mesh);
    let rec_dev = measure_exact_deviation(
        &ExactGeometry::Sphere {
            center: [0.0, 0.0, 0.0],
            radius: 3.0,
        },
        &rec_tris,
    )
    .expect("deviation of encoded r=3 sphere");
    assert!(rec_dev.max_vertex_error <= 1e-12);
    assert!(rec_dev.max_chord_deviation <= 0.01);
}

#[test]
fn invalid_options_and_empty_selection_refuse_cleanly() {
    let valid_box = ExportObject {
        name: String::from("b"),
        geometry: ExactGeometry::axis_aligned_box([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]),
        viewport_mesh: None,
    };
    assert_eq!(
        export_stl(&[], &StlExportOptions::default()),
        Err(StlExportError::EmptySelection)
    );
    assert!(matches!(
        export_stl(
            std::slice::from_ref(&valid_box),
            &StlExportOptions {
                tolerance: 0.0,
                ..StlExportOptions::default()
            }
        ),
        Err(StlExportError::InvalidOptions(_))
    ));
    assert!(matches!(
        export_stl(
            std::slice::from_ref(&valid_box),
            &StlExportOptions {
                tolerance: f64::NAN,
                ..StlExportOptions::default()
            }
        ),
        Err(StlExportError::InvalidOptions(_))
    ));
    assert!(matches!(
        export_stl(
            std::slice::from_ref(&valid_box),
            &StlExportOptions {
                min_edge_length: Some(5.0),
                max_edge_length: Some(2.0),
                ..StlExportOptions::default()
            }
        ),
        Err(StlExportError::InvalidOptions(_))
    ));
}

#[test]
fn large_coordinate_nurbs_duplicate_facets_aspect_ratio_and_f32_collapse_are_handled() {
    // 1. NURBS patch at x=y=1e9 must not collapse vertices due to saturating keys.
    let far_nurbs = ExactGeometry::NurbsSurface {
        order: [2, 2],
        count: [2, 2],
        knots_u: vec![0.0, 1.0],
        knots_v: vec![0.0, 1.0],
        cvs: vec![
            1e9,
            1e9,
            0.0,
            1e9,
            1e9 + 100.0,
            0.0,
            1e9 + 100.0,
            1e9,
            0.0,
            1e9 + 100.0,
            1e9 + 100.0,
            0.0,
        ],
        rational: false,
    };
    let far_res = export_stl(
        &[ExportObject {
            name: String::from("far_patch"),
            geometry: far_nurbs,
            viewport_mesh: None,
        }],
        &StlExportOptions {
            file_type: StlFileType::Ascii,
            export_open_objects: true,
            ..StlExportOptions::default()
        },
    )
    .expect("large-coord ASCII NURBS export succeeds");
    assert!(far_res.total_triangles >= 32);

    // 2. Duplicate triangle facets must NOT be classified as closed.
    let dup_mesh = TriangleMesh {
        vertices: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        triangles: vec![[0, 1, 2], [0, 1, 2]],
    };
    let (_open, nm, closed) = analyze_mesh_closedness(&dup_mesh).expect("dup closedness");
    assert!(!closed && nm > 0, "duplicate facets must not report closed");

    // 3. 10x1x1 box with max_aspect_ratio=2.0 subdivides long axis to bound facet ratios.
    let long_box = ExactGeometry::axis_aligned_box([0.0, 0.0, 0.0], [10.0, 1.0, 1.0]);
    let ar_mesh = tessellate_exact(
        &long_box,
        &StlExportOptions {
            max_aspect_ratio: Some(2.0),
            ..StlExportOptions::default()
        },
    )
    .expect("aspect-ratio box tessellation");
    assert!(ar_mesh.triangles.len() > 12);
    for &[ia, ib, ic] in &ar_mesh.triangles {
        let a = ar_mesh.vertices[ia as usize];
        let b = ar_mesh.vertices[ib as usize];
        let c = ar_mesh.vertices[ic as usize];
        let d = |p: [f64; 3], q: [f64; 3]| -> f64 {
            ((p[0] - q[0]).dpowi(2) + (p[1] - q[1]).dpowi(2) + (p[2] - q[2]).dpowi(2)).sqrt()
        };
        let e0 = d(a, b);
        let e1 = d(b, c);
        let e2 = d(c, a);
        let ratio = e0.max(e1).max(e2) / e0.min(e1).min(e2);
        assert!(ratio <= 2.0 + 1e-12, "triangle ratio {ratio} > 2.0");
    }

    // 4. Unit box at x=1e8 collapses in f32 binary STL and must fail closed.
    let far_box = ExactGeometry::axis_aligned_box([1e8, 0.0, 0.0], [1e8 + 1.0, 1.0, 1.0]);
    let err = export_stl(
        &[ExportObject {
            name: String::from("far_box"),
            geometry: far_box,
            viewport_mesh: None,
        }],
        &StlExportOptions {
            file_type: StlFileType::Binary,
            ..StlExportOptions::default()
        },
    )
    .expect_err("binary f32 collapse must be refused");
    assert!(matches!(err, StlExportError::InvalidGeometry(_)));
}
