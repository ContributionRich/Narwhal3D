//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for exact live-field area computation and rendering in
//! `narwhal_pure_core::dim_area` (Issue #955).

use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::dim_area::{
    compute_area, AnnotationStyle, AreaError, AreaField, AreaGeometry, AreaSourceKind,
    AreaTargetRef, ClosedPlanarCurveSpec, ComponentKind, ComponentRef, DimAreaPlacement, ExactFace,
    FieldStatus, MeshData, SurfaceRecordData, MISSING_FIELD_TEXT,
};
use narwhal_pure_core::unitformat::DisplayMode;
use std::f64::consts::PI;

fn target_ref(id: u8) -> AreaTargetRef {
    AreaTargetRef {
        object_id: [id; 16],
        revision: 1,
        component: None,
    }
}

fn faceted_cylinder_proxy(radius: f64, height: f64, segments: usize) -> MeshData {
    let mut vertices = Vec::with_capacity(segments * 2 + 2);
    vertices.push([0.0, 0.0, 0.0]);
    vertices.push([0.0, 0.0, height]);
    for i in 0..segments {
        let theta = 2.0 * PI * (i as f64) / (segments as f64);
        let x = radius * theta.dcos();
        let y = radius * theta.dsin();
        vertices.push([x, y, 0.0]);
        vertices.push([x, y, height]);
    }
    let mut triangles = Vec::with_capacity(segments * 4);
    for i in 0..segments {
        let next = (i + 1) % segments;
        let b0 = (2 + 2 * i) as u32;
        let t0 = (3 + 2 * i) as u32;
        let b1 = (2 + 2 * next) as u32;
        let t1 = (3 + 2 * next) as u32;
        triangles.push([0, b1, b0]);
        triangles.push([1, t0, t1]);
        triangles.push([b0, b1, t1]);
        triangles.push([b0, t1, t0]);
    }
    MeshData {
        vertices,
        triangles,
    }
}

fn box_geometry(dx: f64, dy: f64, dz: f64) -> AreaGeometry {
    let quads = [
        (
            [0.0, 0.0, 0.0],
            [0.0, dy, 0.0],
            [dx, 0.0, 0.0],
            [dx, dy, 0.0],
        ),
        ([0.0, 0.0, dz], [dx, 0.0, dz], [0.0, dy, dz], [dx, dy, dz]),
        (
            [0.0, 0.0, 0.0],
            [dx, 0.0, 0.0],
            [0.0, 0.0, dz],
            [dx, 0.0, dz],
        ),
        ([0.0, dy, 0.0], [0.0, dy, dz], [dx, dy, 0.0], [dx, dy, dz]),
        (
            [0.0, 0.0, 0.0],
            [0.0, 0.0, dz],
            [0.0, dy, 0.0],
            [0.0, dy, dz],
        ),
        ([dx, 0.0, 0.0], [dx, dy, 0.0], [dx, 0.0, dz], [dx, dy, dz]),
    ];
    let faces = quads
        .into_iter()
        .map(|(p00, p10, p01, p11)| ExactFace::NurbsSurface {
            surface: SurfaceRecordData::bilinear_quad(p00, p10, p01, p11),
            orientation_reversed: false,
        })
        .collect();
    AreaGeometry::Polysurface {
        faces,
        display_mesh: None,
    }
}

fn cylinder_geometry(radius: f64, height: f64, proxy_segments: usize) -> AreaGeometry {
    let wall =
        SurfaceRecordData::rational_cylinder_wall([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], radius, height)
            .unwrap();
    let bottom =
        ClosedPlanarCurveSpec::rational_circle([0.0, 0.0, 0.0], [0.0, 0.0, -1.0], radius).unwrap();
    let top = ClosedPlanarCurveSpec::rational_circle([0.0, 0.0, height], [0.0, 0.0, 1.0], radius)
        .unwrap();
    AreaGeometry::Polysurface {
        faces: vec![
            ExactFace::NurbsSurface {
                surface: wall,
                orientation_reversed: false,
            },
            ExactFace::PlanarTrimmed {
                outer: bottom,
                holes: Vec::new(),
            },
            ExactFace::PlanarTrimmed {
                outer: top,
                holes: Vec::new(),
            },
        ],
        display_mesh: Some(faceted_cylinder_proxy(radius, height, proxy_segments)),
    }
}

#[test]
fn acceptance_circle_r2_exact_area_and_render_time_rounding() {
    let circle = AreaGeometry::ClosedPlanarCurve(
        ClosedPlanarCurveSpec::rational_circle([1.0, -2.0, 3.0], [0.0, 0.0, 1.0], 2.0).unwrap(),
    );
    let field = AreaField::create(
        target_ref(1),
        &circle,
        AnnotationStyle {
            precision: 4,
            display_mode: DisplayMode::Decimal,
            ..AnnotationStyle::default()
        },
        DimAreaPlacement::Text {
            text_point: [1.0, -2.0, 3.0],
        },
    )
    .unwrap();

    let want = 4.0 * PI;
    let stored = field.exact_area.unwrap();
    let rel = (stored - want).abs() / want;
    assert!(rel <= 1e-9, "stored={stored}, want={want}, rel={rel}");
    assert_eq!(field.render_text().unwrap(), "12.5664");
}

#[test]
fn acceptance_box_10x20x30_exact_surface_area_2200() {
    let geom = box_geometry(10.0, 20.0, 30.0);
    let measured = compute_area(&geom).unwrap();
    assert_eq!(measured.source_kind, AreaSourceKind::Polysurface);
    assert!((measured.area - 2200.0).abs() <= 1e-12);
}

#[test]
fn acceptance_cylinder_r1_h2_uses_master_analytic_faces_ignoring_proxy_mesh() {
    let geom = cylinder_geometry(1.0, 2.0, 16);
    let measured = compute_area(&geom).unwrap();
    assert_eq!(measured.source_kind, AreaSourceKind::Polysurface);
    let want = 6.0 * PI;
    let rel = (measured.area - want).abs() / want;
    assert!(
        rel <= 1e-9,
        "cylinder area {} differed from 6*pi ({want}) by rel={rel}",
        measured.area
    );
}

#[test]
fn acceptance_single_polysurface_face_and_hatch_and_mesh_label() {
    let cap = AreaGeometry::PolysurfaceFace {
        face: ExactFace::PlanarTrimmed {
            outer: ClosedPlanarCurveSpec::rational_circle([0.0, 0.0, 2.0], [0.0, 0.0, 1.0], 1.0)
                .unwrap(),
            holes: Vec::new(),
        },
        display_mesh: Some(faceted_cylinder_proxy(1.0, 2.0, 10)),
    };
    let cap_area = compute_area(&cap).unwrap();
    assert_eq!(cap_area.source_kind, AreaSourceKind::PolysurfaceFace);
    assert!((cap_area.area - PI).abs() / PI <= 1e-9);

    let hatch = AreaGeometry::Hatch {
        outer: ClosedPlanarCurveSpec::Polyline {
            points: vec![
                [0.0, 0.0, 0.0],
                [6.0, 0.0, 0.0],
                [6.0, 4.0, 0.0],
                [0.0, 4.0, 0.0],
                [0.0, 0.0, 0.0],
            ],
        },
        holes: vec![ClosedPlanarCurveSpec::Polyline {
            points: vec![
                [1.0, 1.0, 0.0],
                [3.0, 1.0, 0.0],
                [3.0, 3.0, 0.0],
                [1.0, 3.0, 0.0],
                [1.0, 1.0, 0.0],
            ],
        }],
    };
    let hatch_area = compute_area(&hatch).unwrap();
    assert_eq!(hatch_area.source_kind, AreaSourceKind::Hatch);
    assert!((hatch_area.area - 20.0).abs() <= 1e-12);

    let mesh = AreaGeometry::Mesh(MeshData {
        vertices: vec![
            [0.0, 0.0, 0.0],
            [5.0, 0.0, 0.0],
            [5.0, 2.0, 0.0],
            [0.0, 2.0, 0.0],
        ],
        triangles: vec![[0, 1, 2], [0, 2, 3]],
    });
    let field = AreaField::create(
        AreaTargetRef {
            object_id: [2; 16],
            revision: 3,
            component: Some(ComponentRef {
                owner_id: [2; 16],
                kind: ComponentKind::Face,
                occurrence: 0,
                revision: 3,
            }),
        },
        &mesh,
        AnnotationStyle {
            precision: 1,
            display_mode: DisplayMode::Decimal,
            unit_suffix: "cm^2".to_owned(),
            ..AnnotationStyle::default()
        },
        DimAreaPlacement::Leader {
            arrow_point: [2.5, 1.0, 0.0],
            leader_points: vec![[7.0, 4.0, 0.0]],
        },
    )
    .unwrap();
    assert_eq!(field.render_text().unwrap(), "10.0 cm^2 (mesh area)");
}

#[test]
fn acceptance_live_field_recomputes_on_edit_and_shows_missing_on_delete() {
    let mut field = AreaField::create(
        target_ref(7),
        &box_geometry(10.0, 20.0, 30.0),
        AnnotationStyle {
            precision: 0,
            ..AnnotationStyle::default()
        },
        DimAreaPlacement::Text {
            text_point: [0.0, 0.0, 0.0],
        },
    )
    .unwrap();
    assert_eq!(field.render_text().unwrap(), "2200");

    // Edit box to 10x10x10 -> 600
    assert_eq!(
        field.recompute(|_| Some(box_geometry(10.0, 10.0, 10.0))),
        FieldStatus::Valid
    );
    assert!((field.exact_area.unwrap() - 600.0).abs() <= 1e-12);
    assert_eq!(field.render_text().unwrap(), "600");

    // Delete box -> Missing marker
    assert_eq!(field.recompute(|_| None), FieldStatus::Missing);
    assert_eq!(field.render_text().unwrap(), MISSING_FIELD_TEXT);
}

#[test]
fn open_or_non_planar_curves_refuse_cleanly() {
    let open = AreaGeometry::ClosedPlanarCurve(ClosedPlanarCurveSpec::Polyline {
        points: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
    });
    assert_eq!(compute_area(&open), Err(AreaError::CurveNotClosed));

    let non_planar = AreaGeometry::ClosedPlanarCurve(ClosedPlanarCurveSpec::Polyline {
        points: vec![
            [0.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [2.0, 2.0, 0.5],
            [0.0, 2.0, 0.0],
            [0.0, 0.0, 0.0],
        ],
    });
    assert_eq!(compute_area(&non_planar), Err(AreaError::CurveNotPlanar));
}
