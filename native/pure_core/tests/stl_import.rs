//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for `narwhal_pure_core::stl_import` (#974).

use narwhal_pure_core::stl_import::{
    import_stl, ImportedGeometryKind, StlFormat, StlImportError, StlImportOptions, StlUnit,
};

fn unit_cube_triangles(offset: [f64; 3]) -> Vec<[[f64; 3]; 3]> {
    let [ox, oy, oz] = offset;
    let v000 = [ox, oy, oz];
    let v100 = [ox + 1.0, oy, oz];
    let v010 = [ox, oy + 1.0, oz];
    let v110 = [ox + 1.0, oy + 1.0, oz];
    let v001 = [ox, oy, oz + 1.0];
    let v101 = [ox + 1.0, oy, oz + 1.0];
    let v011 = [ox, oy + 1.0, oz + 1.0];
    let v111 = [ox + 1.0, oy + 1.0, oz + 1.0];
    vec![
        // +Z
        [v001, v101, v111],
        [v001, v111, v011],
        // -Z
        [v100, v000, v010],
        [v100, v010, v110],
        // +X
        [v100, v110, v111],
        [v100, v111, v101],
        // -X
        [v010, v000, v001],
        [v010, v001, v011],
        // +Y
        [v110, v010, v011],
        [v110, v011, v111],
        // -Y
        [v000, v100, v101],
        [v000, v101, v001],
    ]
}

fn encode_ascii_stl(name: &str, tris: &[[[f64; 3]; 3]]) -> Vec<u8> {
    let mut out = format!("solid {name}\n");
    for [a, b, c] in tris {
        out.push_str("  facet normal 0 0 1\n    outer loop\n");
        for [x, y, z] in [a, b, c] {
            out.push_str(&format!("      vertex {x} {y} {z}\n"));
        }
        out.push_str("    endloop\n  endfacet\n");
    }
    out.push_str(&format!("endsolid {name}\n"));
    out.into_bytes()
}

fn encode_binary_stl(header_prefix: &[u8], tris: &[[[f64; 3]; 3]]) -> Vec<u8> {
    let mut out = vec![b' '; 80];
    let copy_len = header_prefix.len().min(80);
    out[..copy_len].copy_from_slice(&header_prefix[..copy_len]);
    out.extend_from_slice(&(tris.len() as u32).to_le_bytes());
    for tri in tris {
        out.extend_from_slice(&[0u8; 12]);
        for pt in tri {
            for c in pt {
                out.extend_from_slice(&(*c as f32).to_le_bytes());
            }
        }
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    out
}

#[test]
fn ascii_and_binary_cube_import_as_12_face_meshes() {
    let cube = unit_cube_triangles([0.0, 0.0, 0.0]);
    let ascii = encode_ascii_stl("cube", &cube);
    let binary = encode_binary_stl(b"binary cube", &cube);

    let opts = StlImportOptions {
        weld_angle_deg: 180.0,
        split_disjoint: false,
        file_units: StlUnit::Millimeters,
        doc_units: StlUnit::Millimeters,
    };

    let res_ascii = import_stl(&ascii, opts).expect("ascii cube");
    assert_eq!(res_ascii.format, StlFormat::Ascii);
    assert_eq!(res_ascii.meshes.len(), 1);
    assert_eq!(
        res_ascii.meshes[0].geometry_kind,
        ImportedGeometryKind::Mesh
    );
    assert_eq!(res_ascii.meshes[0].faces.len(), 12);
    assert_eq!(res_ascii.meshes[0].vertices.len(), 8);

    let res_bin = import_stl(&binary, opts).expect("binary cube");
    assert_eq!(res_bin.format, StlFormat::Binary);
    assert_eq!(res_bin.meshes.len(), 1);
    assert_eq!(res_bin.meshes[0].geometry_kind, ImportedGeometryKind::Mesh);
    assert_eq!(res_bin.meshes[0].faces.len(), 12);
    assert_eq!(res_bin.meshes[0].vertices.len(), 8);
}

#[test]
fn binary_stl_starting_with_solid_header_is_not_misread_as_ascii() {
    let cube = unit_cube_triangles([0.0, 0.0, 0.0]);
    let binary_solid = encode_binary_stl(b"solid binary header", &cube);
    let res = import_stl(
        &binary_solid,
        StlImportOptions {
            weld_angle_deg: 180.0,
            ..Default::default()
        },
    )
    .expect("binary STL with solid header");
    assert_eq!(res.format, StlFormat::Binary);
    assert_eq!(res.meshes.len(), 1);
    assert_eq!(res.meshes[0].faces.len(), 12);
    assert_eq!(res.meshes[0].vertices.len(), 8);
}

#[test]
fn split_disjoint_splits_two_cubes_regardless_of_weld_angle() {
    let mut two_cubes = unit_cube_triangles([0.0, 0.0, 0.0]);
    two_cubes.extend(unit_cube_triangles([10.0, 0.0, 0.0]));
    let bytes = encode_binary_stl(b"two cubes", &two_cubes);

    for weld_angle_deg in [0.0, 45.0, 180.0] {
        let split = import_stl(
            &bytes,
            StlImportOptions {
                weld_angle_deg,
                split_disjoint: true,
                ..Default::default()
            },
        )
        .expect("split two cubes");
        assert_eq!(
            split.meshes.len(),
            2,
            "weld_angle={weld_angle_deg} should still split into 2 cubes"
        );
        assert_eq!(split.meshes[0].faces.len(), 12);
        assert_eq!(split.meshes[1].faces.len(), 12);
        assert_eq!(split.meshes[0].geometry_kind, ImportedGeometryKind::Mesh);
        assert_eq!(split.meshes[1].geometry_kind, ImportedGeometryKind::Mesh);
    }

    let combined = import_stl(
        &bytes,
        StlImportOptions {
            weld_angle_deg: 180.0,
            split_disjoint: false,
            ..Default::default()
        },
    )
    .expect("combined two cubes");
    assert_eq!(combined.meshes.len(), 1);
    assert_eq!(combined.meshes[0].faces.len(), 24);
    assert_eq!(combined.meshes[0].vertices.len(), 16);
}

#[test]
fn weld_angle_controls_vertex_merging_and_sharp_creases() {
    let cube = unit_cube_triangles([0.0, 0.0, 0.0]);
    let ascii = encode_ascii_stl("cube", &cube);

    let full_weld = import_stl(
        &ascii,
        StlImportOptions {
            weld_angle_deg: 180.0,
            ..Default::default()
        },
    )
    .expect("weld 180");
    assert_eq!(full_weld.meshes[0].vertices.len(), 8);
    assert_eq!(full_weld.meshes[0].faces.len(), 12);

    let crease_preserve = import_stl(
        &ascii,
        StlImportOptions {
            weld_angle_deg: 45.0,
            ..Default::default()
        },
    )
    .expect("weld 45");
    assert_eq!(crease_preserve.meshes[0].vertices.len(), 24);
    assert_eq!(crease_preserve.meshes[0].faces.len(), 12);

    let unwelded = import_stl(
        &ascii,
        StlImportOptions {
            weld_angle_deg: 0.0,
            ..Default::default()
        },
    )
    .expect("weld 0");
    assert_eq!(unwelded.meshes[0].vertices.len(), 36);
    assert_eq!(unwelded.meshes[0].faces.len(), 12);
}

#[test]
fn weld_angle_separates_smooth_band_from_sharp_cap() {
    // Two triangles in the XY plane (normal +Z) plus two triangles tilted by ~26.565 deg
    // sharing edge (0,0,0)-(1,0,0) with one another, and a perpendicular wall at 90 deg.
    let tris = vec![
        [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], // normal (0, 0, 1)
        [[0.0, 0.0, 0.0], [1.0, -1.0, 0.5], [1.0, 0.0, 0.0]], // tilted ~26.565 deg from +Z
        [[0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]], // normal (0, -1, 0), 90 deg from +Z
    ];
    let bytes = encode_ascii_stl("ridge", &tris);

    // At 35 deg: first two triangles weld along shared edge (0,0,0)-(1,0,0),
    // while the 90-deg vertical wall stays unwelded at that edge.
    let res_35 = import_stl(
        &bytes,
        StlImportOptions {
            weld_angle_deg: 35.0,
            ..Default::default()
        },
    )
    .expect("weld 35");
    // 4 vertices for the two welded triangles + 3 separate vertices for the 90-deg wall = 7.
    assert_eq!(res_35.meshes[0].vertices.len(), 7);
    assert_eq!(res_35.meshes[0].faces.len(), 3);

    // At 180 deg: all shared positions weld -> 5 unique positions.
    let res_180 = import_stl(
        &bytes,
        StlImportOptions {
            weld_angle_deg: 180.0,
            ..Default::default()
        },
    )
    .expect("weld 180");
    assert_eq!(res_180.meshes[0].vertices.len(), 5);
}

#[test]
fn unit_scaling_transforms_coordinates_accurately() {
    let cube = unit_cube_triangles([0.0, 0.0, 0.0]);
    let ascii = encode_ascii_stl("unit_cube", &cube);

    let mm_to_m = import_stl(
        &ascii,
        StlImportOptions {
            weld_angle_deg: 180.0,
            split_disjoint: false,
            file_units: StlUnit::Millimeters,
            doc_units: StlUnit::Meters,
        },
    )
    .expect("mm to m");
    for v in &mm_to_m.meshes[0].vertices {
        for &c in v {
            assert!(c == 0.0 || (c - 0.001).abs() < 1e-15, "got {c}");
        }
    }

    let in_to_mm = import_stl(
        &ascii,
        StlImportOptions {
            weld_angle_deg: 180.0,
            split_disjoint: false,
            file_units: StlUnit::Inches,
            doc_units: StlUnit::Millimeters,
        },
    )
    .expect("in to mm");
    for v in &in_to_mm.meshes[0].vertices {
        for &c in v {
            assert!(c == 0.0 || (c - 25.4).abs() < 1e-12, "got {c}");
        }
    }
}

#[test]
fn malformed_truncated_and_non_finite_inputs_are_rejected() {
    let cube = unit_cube_triangles([0.0, 0.0, 0.0]);
    let full_bin = encode_binary_stl(b"cube", &cube);

    // Truncated header
    assert!(matches!(
        import_stl(&full_bin[..80], StlImportOptions::default()),
        Err(StlImportError::Malformed(_))
    ));
    // Truncated facet payload
    assert!(matches!(
        import_stl(&full_bin[..100], StlImportOptions::default()),
        Err(StlImportError::Malformed(_))
    ));
    // Binary with solid header, truncated
    let mut solid_trunc = encode_binary_stl(b"solid header", &cube);
    solid_trunc.truncate(100);
    assert!(import_stl(&solid_trunc, StlImportOptions::default()).is_err());

    // Malformed ASCII: missing endfacet, missing endsolid, trailing garbage
    assert!(matches!(
        import_stl(
            b"solid s\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nendsolid s\n",
            StlImportOptions::default()
        ),
        Err(StlImportError::Malformed(_))
    ));
    assert!(matches!(
        import_stl(b"solid s\n", StlImportOptions::default()),
        Err(StlImportError::Malformed(_))
    ));
    assert!(matches!(
        import_stl(
            b"solid s\nendsolid s\ngarbage\n",
            StlImportOptions::default()
        ),
        Err(StlImportError::Malformed(_))
    ));

    // Non-finite ASCII coordinate
    assert!(matches!(
        import_stl(
            b"solid s\nfacet normal 0 0 1\nouter loop\nvertex NaN 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid s\n",
            StlImportOptions::default()
        ),
        Err(StlImportError::NonFiniteCoordinate)
    ));

    // Non-finite binary coordinate
    let mut nan_bin = encode_binary_stl(
        b"nan",
        &[[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]],
    );
    nan_bin[96..100].copy_from_slice(&f32::NAN.to_le_bytes());
    assert!(matches!(
        import_stl(&nan_bin, StlImportOptions::default()),
        Err(StlImportError::NonFiniteCoordinate)
    ));

    // Invalid weld angles
    let ascii = encode_ascii_stl("cube", &cube);
    for bad_angle in [-0.1, 180.1, f64::NAN, f64::INFINITY] {
        assert!(matches!(
            import_stl(
                &ascii,
                StlImportOptions {
                    weld_angle_deg: bad_angle,
                    ..Default::default()
                }
            ),
            Err(StlImportError::InvalidWeldAngle)
        ));
    }

    // Valid empty ASCII and binary STLs return zero meshes cleanly
    let empty_ascii = import_stl(
        b"solid empty\nendsolid empty\n",
        StlImportOptions::default(),
    )
    .expect("empty ascii");
    assert!(empty_ascii.meshes.is_empty());
    let empty_bin = import_stl(
        &encode_binary_stl(b"solid empty", &[]),
        StlImportOptions::default(),
    )
    .expect("empty binary");
    assert_eq!(empty_bin.format, StlFormat::Binary);
    assert!(empty_bin.meshes.is_empty());

    // Unit parser sanity
    assert_eq!(StlUnit::parse("mm"), Some(StlUnit::Millimeters));
    assert_eq!(StlUnit::parse("Inches"), Some(StlUnit::Inches));
    assert_eq!(StlUnit::parse("bogus"), None);
}

#[test]
fn extreme_unit_scaling_and_tiny_normals_and_strict_ascii_edges() {
    // 1. 1e306 meters -> kilometers (~1e303) must not overflow intermediate multiplication.
    let huge_ascii = b"solid huge\nfacet normal 0 0 1\nouter loop\nvertex 1e306 0 0\nvertex 0 1e306 0\nvertex 0 0 1e306\nendloop\nendfacet\nendsolid huge\n";
    let scaled = import_stl(
        huge_ascii,
        StlImportOptions {
            weld_angle_deg: 45.0,
            split_disjoint: false,
            file_units: StlUnit::Meters,
            doc_units: StlUnit::Kilometers,
        },
    )
    .expect("1e306 m to km");
    assert!((scaled.meshes[0].vertices[0][0] - 1e303).abs() < 1e290);

    // 2. Tiny 1e-100 coplanar square welds to 4 vertices at 45 deg.
    let tiny = [
        [[0.0, 0.0, 0.0], [1e-100, 0.0, 0.0], [1e-100, 1e-100, 0.0]],
        [[0.0, 0.0, 0.0], [1e-100, 1e-100, 0.0], [0.0, 1e-100, 0.0]],
    ];
    let tiny_res = import_stl(
        &encode_ascii_stl("tiny", &tiny),
        StlImportOptions {
            weld_angle_deg: 45.0,
            ..Default::default()
        },
    )
    .expect("tiny coplanar square");
    assert_eq!(tiny_res.meshes[0].vertices.len(), 4);
    assert_eq!(tiny_res.meshes[0].faces.len(), 2);

    // 3. Multi-solid closed passes; second unclosed solid fails; missing outer loop fails.
    let two_closed = b"solid a\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid a\nsolid b\nfacet normal 0 0 1\nouter loop\nvertex 2 0 0\nvertex 3 0 0\nvertex 2 1 0\nendloop\nendfacet\nendsolid b\n";
    let multi = import_stl(two_closed, StlImportOptions::default()).expect("two closed solids");
    assert_eq!(multi.meshes[0].faces.len(), 2);

    let second_unclosed = b"solid a\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid a\nsolid b\nfacet normal 0 0 1\nouter loop\nvertex 2 0 0\nvertex 3 0 0\nvertex 2 1 0\nendloop\nendfacet\n";
    assert!(matches!(
        import_stl(second_unclosed, StlImportOptions::default()),
        Err(StlImportError::Malformed(_))
    ));

    let missing_loop = b"solid a\nfacet normal 0 0 1\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendfacet\nendsolid a\n";
    assert!(matches!(
        import_stl(missing_loop, StlImportOptions::default()),
        Err(StlImportError::Malformed(_))
    ));

    // 4. Repeated-position facet [A, A, B] is discarded consistently across all weld angles.
    let repeated = encode_ascii_stl(
        "rep",
        &[[[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]],
    );
    for angle in [0.0, 45.0, 180.0] {
        let r = import_stl(
            &repeated,
            StlImportOptions {
                weld_angle_deg: angle,
                ..Default::default()
            },
        )
        .expect("repeated facet yields empty");
        assert!(
            r.meshes.is_empty(),
            "angle={angle} should drop repeated-position facet"
        );
    }

    // 5. Nearly-180 angle does not trigger global vertex-only position welding.
    let pinch = encode_ascii_stl(
        "pinch",
        &[
            [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            [[0.0, 0.0, 0.0], [-1.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
        ],
    );
    let near_180 = import_stl(
        &pinch,
        StlImportOptions {
            weld_angle_deg: 179.9999999999995,
            split_disjoint: false,
            ..Default::default()
        },
    )
    .expect("near 180");
    assert_eq!(near_180.meshes[0].vertices.len(), 6);
    let exact_180 = import_stl(
        &pinch,
        StlImportOptions {
            weld_angle_deg: 180.0,
            split_disjoint: false,
            ..Default::default()
        },
    )
    .expect("exact 180");
    assert_eq!(exact_180.meshes[0].vertices.len(), 5);

    // 6. 1 x 1e-200 anisotropic rectangle welds to 4 vertices at 45 deg.
    let aniso = [
        [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1e-200, 0.0]],
        [[0.0, 0.0, 0.0], [1.0, 1e-200, 0.0], [0.0, 1e-200, 0.0]],
    ];
    let aniso_res = import_stl(
        &encode_ascii_stl("aniso", &aniso),
        StlImportOptions {
            weld_angle_deg: 45.0,
            ..Default::default()
        },
    )
    .expect("1x1e-200 rectangle");
    assert_eq!(aniso_res.meshes[0].vertices.len(), 4);

    // 7. Extreme +/-1e308 coordinates weld across shared diagonal at 45 deg.
    let extreme = [
        [
            [-1e308, -1e308, 0.0],
            [1e308, -1e308, 0.0],
            [1e308, 1e308, 0.0],
        ],
        [
            [-1e308, -1e308, 0.0],
            [1e308, 1e308, 0.0],
            [-1e308, 1e308, 0.0],
        ],
    ];
    let extreme_res = import_stl(
        &encode_ascii_stl("extreme", &extreme),
        StlImportOptions {
            weld_angle_deg: 45.0,
            ..Default::default()
        },
    )
    .expect("extreme +/-1e308");
    assert_eq!(extreme_res.meshes[0].vertices.len(), 4);

    // 8. Opposite normals sharing an edge stay unwelded at 179.99999 deg and weld at 180.0.
    let opposite_edge = encode_ascii_stl(
        "opp",
        &[
            [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            [[0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]],
        ],
    );
    let opp_below = import_stl(
        &opposite_edge,
        StlImportOptions {
            weld_angle_deg: 179.99999,
            ..Default::default()
        },
    )
    .expect("opp below 180");
    assert_eq!(opp_below.meshes[0].vertices.len(), 6);
    let opp_180 = import_stl(
        &opposite_edge,
        StlImportOptions {
            weld_angle_deg: 180.0,
            ..Default::default()
        },
    )
    .expect("opp at 180");
    assert_eq!(opp_180.meshes[0].vertices.len(), 3);

    // 9. Repeated-position facet [A, A, B] cannot bridge two disconnected valid triangles.
    let bridged = encode_ascii_stl(
        "bridged",
        &[
            [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            [[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [10.0, 0.0, 0.0]],
            [[10.0, 0.0, 0.0], [11.0, 0.0, 0.0], [10.0, 1.0, 0.0]],
        ],
    );
    let bridged_res = import_stl(
        &bridged,
        StlImportOptions {
            split_disjoint: true,
            ..Default::default()
        },
    )
    .expect("bridged split");
    assert_eq!(bridged_res.meshes.len(), 2);
}
