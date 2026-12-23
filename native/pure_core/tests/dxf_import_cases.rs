//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for `narwhal_pure_core::dxf_import` (#967).

use narwhal_pure_core::dxf_import::*;

fn dxf_doc(header: &str, tables: &str, entities: &str) -> Vec<u8> {
    format!(
        "0\nSECTION\n2\nHEADER\n{header}0\nENDSEC\n\
         0\nSECTION\n2\nTABLES\n{tables}0\nENDSEC\n\
         0\nSECTION\n2\nENTITIES\n{entities}0\nENDSEC\n\
         0\nEOF\n"
    )
    .into_bytes()
}

#[test]
fn exact_curves_line_arc_circle_lwpolyline_bulge_and_spline() {
    let entities = "\
0\nLINE\n8\nCurves\n10\n0\n20\n0\n30\n0\n11\n10\n21\n0\n31\n0\n\
0\nARC\n8\nCurves\n10\n0\n20\n0\n30\n0\n40\n5\n50\n0\n51\n90\n\
0\nCIRCLE\n8\nCurves\n10\n2\n20\n3\n30\n0\n40\n4\n\
0\nLWPOLYLINE\n8\nCurves\n70\n1\n10\n0\n20\n0\n42\n1.0\n10\n10\n20\n0\n42\n0.0\n\
0\nSPLINE\n8\nCurves\n70\n12\n71\n2\n72\n6\n73\n3\n\
40\n0\n40\n0\n40\n0\n40\n1\n40\n1\n40\n1\n\
10\n0\n20\n0\n30\n0\n10\n1\n20\n1\n30\n0\n10\n2\n20\n0\n30\n0\n\
41\n1.0\n41\n0.7071067811865476\n41\n1.0\n";
    let res = import_dxf(
        &dxf_doc("9\n$INSUNITS\n70\n4\n", "", entities),
        &DxfImportOptions::default(),
    )
    .expect("import exact curves");
    assert_eq!(res.entities.len(), 5);

    assert_eq!(
        res.entities[0].geometry,
        ImportedGeometry::Line {
            start: [0.0, 0.0, 0.0],
            end: [10.0, 0.0, 0.0],
        }
    );

    // ARC must be exact Arc, NEVER a polyline
    match &res.entities[1].geometry {
        ImportedGeometry::Arc(arc) => {
            assert!((arc.radius - 5.0).abs() < 1e-12);
            assert!((arc.start_point[0] - 5.0).abs() < 1e-12);
            assert!(arc.start_point[1].abs() < 1e-12);
            assert!(arc.end_point[0].abs() < 1e-12);
            assert!((arc.end_point[1] - 5.0).abs() < 1e-12);
            assert!((arc.sweep_rad - std::f64::consts::FRAC_PI_2).abs() < 1e-12);
        }
        other => panic!("expected exact Arc, got {other:?}"),
    }

    match &res.entities[2].geometry {
        ImportedGeometry::Circle(circle) => {
            assert_eq!(circle.center, [2.0, 3.0, 0.0]);
            assert!((circle.radius - 4.0).abs() < 1e-12);
        }
        other => panic!("expected exact Circle, got {other:?}"),
    }

    match &res.entities[3].geometry {
        ImportedGeometry::Polycurve { segments, closed } => {
            assert!(*closed);
            assert_eq!(segments.len(), 2);
            match &segments[0] {
                PolycurveSegment::Arc(a) => {
                    assert_eq!(a.center, [5.0, 0.0, 0.0]);
                    assert!((a.radius - 5.0).abs() < 1e-12);
                    assert!((a.sweep_rad - std::f64::consts::PI).abs() < 1e-12);
                }
                other => panic!("expected bulge Arc segment, got {other:?}"),
            }
            assert!(matches!(
                segments[1],
                PolycurveSegment::Line {
                    start: [10.0, 0.0, 0.0],
                    end: [0.0, 0.0, 0.0]
                }
            ));
        }
        other => panic!("expected exact Polycurve, got {other:?}"),
    }

    match &res.entities[4].geometry {
        ImportedGeometry::NurbsCurve(nurbs) => {
            assert_eq!(nurbs.degree, 2);
            assert!(nurbs.rational);
            assert_eq!(nurbs.knots, vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
            assert_eq!(nurbs.control_points.len(), 3);
            assert_eq!(nurbs.weights.len(), 3);
        }
        other => panic!("expected exact NurbsCurve, got {other:?}"),
    }
}

#[test]
fn three_d_face_and_polyface_polyline_import_as_mesh() {
    let entities = "\
0\n3DFACE\n8\nMeshLayer\n\
10\n0\n20\n0\n30\n0\n\
11\n1\n21\n0\n31\n0\n\
12\n1\n22\n1\n32\n0\n\
13\n1\n23\n1\n33\n0\n\
0\n3DFACE\n8\nMeshLayer\n\
10\n0\n20\n0\n30\n1\n\
11\n2\n21\n0\n31\n1\n\
12\n2\n22\n2\n32\n1\n\
13\n0\n23\n2\n33\n1\n\
0\nPOLYLINE\n8\nMeshLayer\n66\n1\n70\n64\n\
0\nVERTEX\n70\n192\n10\n0\n20\n0\n30\n0\n\
0\nVERTEX\n70\n192\n10\n1\n20\n0\n30\n0\n\
0\nVERTEX\n70\n192\n10\n1\n20\n1\n30\n0\n\
0\nVERTEX\n70\n192\n10\n0\n20\n1\n30\n0\n\
0\nVERTEX\n70\n128\n71\n1\n72\n2\n73\n-3\n\
0\nVERTEX\n70\n128\n71\n1\n72\n3\n73\n4\n74\n2\n\
0\nSEQEND\n";

    let res = import_dxf(&dxf_doc("", "", entities), &DxfImportOptions::default())
        .expect("import meshes");
    assert_eq!(res.entities.len(), 3);

    match &res.entities[0].geometry {
        ImportedGeometry::Mesh(m) => {
            assert_eq!(m.vertices.len(), 3);
            assert_eq!(m.faces, vec![MeshFace::Tri([0, 1, 2])]);
        }
        other => panic!("expected tri Mesh from 3DFACE, got {other:?}"),
    }

    match &res.entities[1].geometry {
        ImportedGeometry::Mesh(m) => {
            assert_eq!(m.vertices.len(), 4);
            assert_eq!(m.faces, vec![MeshFace::Quad([0, 1, 2, 3])]);
        }
        other => panic!("expected quad Mesh from 3DFACE, got {other:?}"),
    }

    match &res.entities[2].geometry {
        ImportedGeometry::Mesh(m) => {
            assert_eq!(m.vertices.len(), 4);
            assert_eq!(
                m.faces,
                vec![MeshFace::Tri([0, 1, 2]), MeshFace::Quad([0, 2, 3, 1])]
            );
        }
        other => panic!("expected polyface Mesh, got {other:?}"),
    }
}

#[test]
fn aci7_maps_by_viewport_background_for_layers_and_entities() {
    let tables = "\
0\nTABLE\n2\nLAYER\n\
0\nLAYER\n2\nWhiteLayer\n62\n7\n6\nContinuous\n\
0\nENDTAB\n";
    let entities = "\
0\nLINE\n8\nWhiteLayer\n10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n\
0\nLINE\n8\nWhiteLayer\n62\n7\n10\n0\n20\n1\n30\n0\n11\n1\n21\n1\n31\n0\n";
    let dxf = dxf_doc("", tables, entities);

    let light = import_dxf(
        &dxf,
        &DxfImportOptions {
            light_viewport_background: true,
            ..DxfImportOptions::default()
        },
    )
    .expect("light bg");
    assert_eq!(light.layers[0].resolved_rgb, [0, 0, 0]);
    assert_eq!(light.entities[0].resolved_rgb, [0, 0, 0]);
    assert_eq!(light.entities[1].resolved_rgb, [0, 0, 0]);

    let dark = import_dxf(
        &dxf,
        &DxfImportOptions {
            light_viewport_background: false,
            ..DxfImportOptions::default()
        },
    )
    .expect("dark bg");
    assert_eq!(dark.layers[0].resolved_rgb, [255, 255, 255]);
    assert_eq!(dark.entities[0].resolved_rgb, [255, 255, 255]);
    assert_eq!(dark.entities[1].resolved_rgb, [255, 255, 255]);
}

#[test]
fn unreferenced_layers_and_linetypes_respect_options() {
    let tables = "\
0\nTABLE\n2\nLAYER\n\
0\nLAYER\n2\nUsedLayer\n62\n1\n6\nDashed\n\
0\nLAYER\n2\nUnusedLayer\n62\n3\n6\nPhantom\n\
0\nENDTAB\n\
0\nTABLE\n2\nLTYPE\n\
0\nLTYPE\n2\nDashed\n3\nDashed line\n40\n10\n49\n6\n49\n-4\n\
0\nLTYPE\n2\nPhantom\n3\nPhantom line\n40\n12\n49\n8\n49\n-4\n\
0\nLTYPE\n2\nCenter\n3\nCenter line\n40\n16\n49\n10\n49\n-6\n\
0\nENDTAB\n";
    let entities = "0\nLINE\n8\nUsedLayer\n10\n0\n20\n0\n30\n0\n11\n5\n21\n0\n31\n0\n";
    let dxf = dxf_doc("", tables, entities);

    let filtered = import_dxf(&dxf, &DxfImportOptions::default()).expect("filtered");
    assert_eq!(filtered.layers.len(), 1);
    assert_eq!(filtered.layers[0].name, "UsedLayer");
    assert_eq!(filtered.linetypes.len(), 1);
    assert_eq!(filtered.linetypes[0].name, "Dashed");

    let keep_all = import_dxf(
        &dxf,
        &DxfImportOptions {
            import_unreferenced_layers: true,
            import_unreferenced_linetypes: true,
            ..DxfImportOptions::default()
        },
    )
    .expect("keep all");
    assert_eq!(keep_all.layers.len(), 2);
    assert!(!keep_all.layers[1].is_referenced);
    assert_eq!(keep_all.linetypes.len(), 3);
    assert!(keep_all.linetypes[1].is_referenced); // Phantom is used by emitted UnusedLayer
    assert!(!keep_all.linetypes[2].is_referenced); // Center is truly unreferenced
}

#[test]
fn wide_polyline_becomes_planar_surface_when_enabled() {
    let entities = "\
0\nLWPOLYLINE\n8\n0\n70\n0\n43\n2.0\n\
10\n0\n20\n0\n10\n10\n20\n0\n";
    let dxf = dxf_doc("", "", entities);

    let as_curve = import_dxf(&dxf, &DxfImportOptions::default()).expect("as curve");
    assert!(matches!(
        as_curve.entities[0].geometry,
        ImportedGeometry::Polyline { .. }
    ));

    let as_surface = import_dxf(
        &dxf,
        &DxfImportOptions {
            wide_polylines_as_surfaces: true,
            ..DxfImportOptions::default()
        },
    )
    .expect("as surface");
    match &as_surface.entities[0].geometry {
        ImportedGeometry::PlanarSurface(surf) => {
            assert_eq!(surf.segments.len(), 1);
            assert!((surf.segments[0].start_width - 2.0).abs() < 1e-12);
            assert_eq!(surf.segments[0].left_start, [0.0, 1.0, 0.0]);
            assert_eq!(surf.segments[0].right_start, [0.0, -1.0, 0.0]);
            assert_eq!(surf.segments[0].left_end, [10.0, 1.0, 0.0]);
            assert_eq!(surf.segments[0].right_end, [10.0, -1.0, 0.0]);
        }
        other => panic!("expected PlanarSurface, got {other:?}"),
    }
}

#[test]
fn xdata_and_ucs_import_cleanly() {
    let tables = "\
0\nTABLE\n2\nUCS\n\
0\nUCS\n2\nBracketPlane\n\
10\n10\n20\n20\n30\n30\n\
11\n0\n21\n1\n31\n0\n\
12\n-1\n22\n0\n32\n0\n\
0\nENDTAB\n";
    let entities = "\
0\nLINE\n8\n0\n10\n0\n20\n0\n30\n0\n11\n5\n21\n0\n31\n0\n\
1001\nPartTag\n1000\nFLANGE-42\n1000\nREV-B\n";
    let dxf = dxf_doc("9\n$INSUNITS\n70\n5\n", tables, entities);
    let res = import_dxf(
        &dxf,
        &DxfImportOptions {
            doc_units: DxfUnit::Millimeters, // cm -> mm = x10
            ..DxfImportOptions::default()
        },
    )
    .expect("import ucs and xdata");

    assert_eq!(res.cplanes.len(), 1);
    assert_eq!(res.cplanes[0].name, "BracketPlane");
    assert_eq!(res.cplanes[0].frame.origin, [100.0, 200.0, 300.0]);
    assert_eq!(res.cplanes[0].frame.x_axis, [0.0, 1.0, 0.0]);
    assert_eq!(res.cplanes[0].frame.y_axis, [-1.0, 0.0, 0.0]);
    assert_eq!(res.cplanes[0].frame.z_axis, [0.0, 0.0, 1.0]);

    assert_eq!(
        res.entities[0].user_text,
        vec![
            UserTextEntry {
                key: "PartTag".to_owned(),
                value: "FLANGE-42".to_owned()
            },
            UserTextEntry {
                key: "PartTag[1]".to_owned(),
                value: "REV-B".to_owned()
            },
        ]
    );
}

#[test]
fn file_units_override_wide_bulge_surface_polygon_mesh_and_reserved_xdata() {
    let entities = "\
0\nLWPOLYLINE\n8\n0\n70\n0\n43\n1.0\n\
10\n0\n20\n0\n42\n1.0\n10\n2\n20\n0\n\
0\nPOLYLINE\n8\n0\n66\n1\n70\n16\n71\n2\n72\n2\n\
0\nVERTEX\n70\n64\n10\n0\n20\n0\n30\n0\n\
0\nVERTEX\n70\n64\n10\n1\n20\n0\n30\n0\n\
0\nVERTEX\n70\n64\n10\n0\n20\n1\n30\n0\n\
0\nVERTEX\n70\n64\n10\n1\n20\n1\n30\n0\n\
0\nSEQEND\n\
0\nLINE\n8\n0\n10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n\
1001\nNarwhal3D:Recipe\n1000\nforged\n";

    let dxf = dxf_doc("9\n$INSUNITS\n70\n4\n", "", entities);
    let res = import_dxf(
        &dxf,
        &DxfImportOptions {
            wide_polylines_as_surfaces: true,
            file_units: Some(DxfUnit::Inches),
            doc_units: DxfUnit::Millimeters,
            ..DxfImportOptions::default()
        },
    )
    .expect("import with overrides");

    assert!((res.unit_scale - 25.4).abs() < 1e-12);
    assert_eq!(res.entities.len(), 3);

    match &res.entities[0].geometry {
        ImportedGeometry::PlanarSurface(surf) => {
            assert_eq!(surf.segments.len(), 1);
            assert!(matches!(
                surf.segments[0].centerline,
                PolycurveSegment::Arc(_)
            ));
            assert!((surf.segments[0].start_width - 25.4).abs() < 1e-9);
        }
        other => panic!("expected PlanarSurface, got {other:?}"),
    }

    match &res.entities[1].geometry {
        ImportedGeometry::Mesh(m) => {
            assert_eq!(m.vertices.len(), 4);
            assert_eq!(m.faces, vec![MeshFace::Quad([0, 2, 3, 1])]);
        }
        other => panic!("expected polygon Mesh, got {other:?}"),
    }

    assert_eq!(
        res.entities[2].user_text,
        vec![UserTextEntry {
            key: "xdata:Narwhal3D:Recipe".to_owned(),
            value: "forged".to_owned(),
        }]
    );
}

#[test]
fn survey_units_parsecs_and_unrecognized_insunits_handling() {
    let all_units = [
        DxfUnit::Inches,
        DxfUnit::Feet,
        DxfUnit::Miles,
        DxfUnit::Millimeters,
        DxfUnit::Centimeters,
        DxfUnit::Meters,
        DxfUnit::Kilometers,
        DxfUnit::Microinches,
        DxfUnit::Mils,
        DxfUnit::Yards,
        DxfUnit::Angstroms,
        DxfUnit::Nanometers,
        DxfUnit::Microns,
        DxfUnit::Decimeters,
        DxfUnit::Dekameters,
        DxfUnit::Hectometers,
        DxfUnit::Gigameters,
        DxfUnit::AstronomicalUnits,
        DxfUnit::LightYears,
        DxfUnit::Parsecs,
        DxfUnit::USSurveyFeet,
    ];
    for u in all_units {
        assert!(
            u.millimeters_per_unit().is_some(),
            "missing scale for {u:?}"
        );
    }

    let survey_dxf = dxf_doc(
        "9\n$INSUNITS\n70\n21\n",
        "",
        "0\nLINE\n8\n0\n10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n",
    );
    let survey = import_dxf(&survey_dxf, &DxfImportOptions::default()).expect("survey feet");
    assert_eq!(survey.source_units, Some(DxfUnit::USSurveyFeet));
    assert!((survey.unit_scale - (1_200_000.0 / 3937.0)).abs() < 1e-12);

    let parsecs_override = import_dxf(
        &survey_dxf,
        &DxfImportOptions {
            file_units: Some(DxfUnit::Parsecs),
            doc_units: DxfUnit::Millimeters,
            ..DxfImportOptions::default()
        },
    )
    .expect("parsecs override");
    assert!((parsecs_override.unit_scale / 3.08567758e19 - 1.0).abs() < 1e-15);

    let unknown_dxf = dxf_doc("9\n$INSUNITS\n70\n99\n", "", "");
    assert_eq!(
        import_dxf(&unknown_dxf, &DxfImportOptions::default()),
        Err(DxfImportError::UnsupportedInsunits(99))
    );
}

#[test]
fn rejects_missing_endsec_or_eof_even_with_even_lines() {
    let missing_eof =
        b"0\nSECTION\n2\nENTITIES\n0\nLINE\n8\n0\n10\n0\n20\n0\n11\n1\n21\n0\n0\nENDSEC\n";
    assert_eq!(
        import_dxf(missing_eof, &DxfImportOptions::default()),
        Err(DxfImportError::TruncatedStream)
    );
    let missing_endsec =
        b"0\nSECTION\n2\nENTITIES\n0\nLINE\n8\n0\n10\n0\n20\n0\n11\n1\n21\n0\n0\nEOF\n";
    assert_eq!(
        import_dxf(missing_endsec, &DxfImportOptions::default()),
        Err(DxfImportError::TruncatedStream)
    );
}

#[test]
fn skips_overflowing_arc_and_linetype_while_keeping_valid_records() {
    let tables = "\
0\nTABLE\n2\nLTYPE\n\
0\nLTYPE\n2\nHugeLtype\n40\n1e308\n49\n1.0\n\
0\nLTYPE\n2\nGoodLtype\n40\n10.0\n49\n5.0\n49\n-5.0\n\
0\nENDTAB\n";
    let entities = "\
0\nARC\n8\n0\n10\n1e308\n20\n0\n30\n0\n40\n1e308\n50\n0\n51\n90\n\
0\nLINE\n8\n0\n6\nGoodLtype\n10\n0\n20\n0\n30\n0\n11\n2\n21\n0\n31\n0\n";
    let dxf = dxf_doc("9\n$INSUNITS\n70\n5\n", tables, entities); // cm -> mm (x10)
    let res = import_dxf(
        &dxf,
        &DxfImportOptions {
            verbose_bad_object_report: true,
            ..DxfImportOptions::default()
        },
    )
    .expect("skips bad records cleanly");
    assert_eq!(res.entities.len(), 1);
    assert_eq!(res.linetypes.len(), 1);
    assert_eq!(res.linetypes[0].name, "GoodLtype");
    assert_eq!(res.bad_objects.len(), 2);
}

#[test]
fn legacy_2d_polyline_header_elevation_and_wide_miter_join() {
    let entities = "\
0\nPOLYLINE\n8\n0\n66\n1\n70\n0\n30\n5.0\n\
0\nVERTEX\n10\n0\n20\n0\n\
0\nVERTEX\n10\n10\n20\n0\n\
0\nSEQEND\n\
0\nLWPOLYLINE\n8\n0\n70\n0\n43\n2.0\n\
10\n0\n20\n0\n10\n10\n20\n0\n10\n10\n20\n10\n";
    let dxf = dxf_doc("", "", entities);
    let res = import_dxf(
        &dxf,
        &DxfImportOptions {
            wide_polylines_as_surfaces: true,
            ..DxfImportOptions::default()
        },
    )
    .expect("import 2d polyline and mitered ribbon");
    assert_eq!(res.entities.len(), 2);
    assert_eq!(
        res.entities[0].geometry,
        ImportedGeometry::Polyline {
            points: vec![[0.0, 0.0, 5.0], [10.0, 0.0, 5.0]],
            closed: false,
        }
    );
    match &res.entities[1].geometry {
        ImportedGeometry::PlanarSurface(surf) => {
            assert_eq!(surf.segments.len(), 2);
            assert!((surf.segments[0].left_end[0] - 9.0).abs() < 1e-12);
            assert!((surf.segments[0].left_end[1] - 1.0).abs() < 1e-12);
            assert_eq!(surf.segments[0].left_end, surf.segments[1].left_start);
            assert!((surf.segments[0].right_end[0] - 11.0).abs() < 1e-12);
            assert!((surf.segments[0].right_end[1] - (-1.0)).abs() < 1e-12);
            assert_eq!(surf.segments[0].right_end, surf.segments[1].right_start);
        }
        other => panic!("expected PlanarSurface, got {other:?}"),
    }
}

#[test]
fn cp1252_byblock_measurement_trailing_elev_tapered_miter_and_validation() {
    // 1. Legacy AC1015 / CP1252 byte 0x80 -> '€', $MEASUREMENT=1, ByBlock -> ACI 7
    let mut raw = Vec::new();
    raw.extend_from_slice(
        b"0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1015\n9\n$DWGCODEPAGE\n3\nANSI_1252\n9\n$MEASUREMENT\n70\n1\n0\nENDSEC\n\
          0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n0\nLAYER\n2\nRedLayer\n62\n1\n6\nContinuous\n\
          0\nLAYER\n2\nUnusedLayer\n62\n3\n6\nPhantom\n0\nENDTAB\n\
          0\nTABLE\n2\nLTYPE\n0\nLTYPE\n2\nPhantom\n40\n10\n49\n5\n49\n-5\n0\nENDTAB\n0\nENDSEC\n\
          0\nSECTION\n2\nENTITIES\n\
          0\nLINE\n8\nRedLayer\n62\n0\n10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n1001\nEuroApp\n1000\n",
    );
    raw.push(0x80); // '€' in Windows-1252
    raw.extend_from_slice(
        b"\n\
          0\nLWPOLYLINE\n8\nRedLayer\n70\n0\n10\n0\n20\n0\n40\n2\n41\n4\n10\n10\n20\n0\n40\n2\n41\n2\n10\n10\n20\n10\n38\n7.0\n\
          0\nPOLYLINE\n8\nRedLayer\n66\n1\n70\n0\n0\nVERTEX\n10\n0\n20\n0\n0\nVERTEX\n10\n1\n20\n0\n\
          0\nENDSEC\n0\nEOF\n",
    );

    let res = import_dxf(
        &raw,
        &DxfImportOptions {
            import_unreferenced_layers: true,
            import_unreferenced_linetypes: false,
            wide_polylines_as_surfaces: true,
            light_viewport_background: true,
            ..DxfImportOptions::default()
        },
    )
    .expect("import cp1252 and tapered miter");

    assert_eq!(res.header_measurement, Some(1));
    // UnusedLayer is emitted, so its Phantom linetype must also be retained!
    assert_eq!(res.linetypes.len(), 1);
    assert_eq!(res.linetypes[0].name, "Phantom");

    // POLYLINE missing SEQEND must be rejected cleanly
    assert_eq!(res.bad_objects.len(), 1);
    assert_eq!(res.entities.len(), 2);

    // ByBlock on top-level LINE resolves to ACI 7 ([0,0,0] on light background)
    assert_eq!(res.entities[0].color, ColorValue::ByBlock);
    assert_eq!(res.entities[0].resolved_rgb, [0, 0, 0]);
    assert_eq!(res.entities[0].user_text[0].value, "€");

    // Tapered miter: incoming left edge (0,1)->(10,2) meets outgoing left edge x=9 at (9, 1.9, 7.0)
    match &res.entities[1].geometry {
        ImportedGeometry::PlanarSurface(surf) => {
            assert_eq!(surf.segments.len(), 2);
            assert!((surf.segments[0].left_end[0] - 9.0).abs() < 1e-9);
            assert!((surf.segments[0].left_end[1] - 1.9).abs() < 1e-9);
            assert!((surf.segments[0].left_end[2] - 7.0).abs() < 1e-9);
            assert_eq!(surf.segments[0].left_end, surf.segments[1].left_start);
        }
        other => panic!("expected PlanarSurface, got {other:?}"),
    }

    // Incomplete coordinate tuple & empty SPLINE knot interval rejected as bad objects
    let bad_entities = "\
0\nLWPOLYLINE\n8\n0\n10\n0\n10\n5\n20\n0\n\
0\nSPLINE\n8\n0\n71\n1\n72\n4\n73\n2\n40\n0\n40\n0\n40\n0\n40\n0\n10\n0\n20\n0\n10\n1\n20\n0\n";
    let bad_res = import_dxf(&dxf_doc("", "", bad_entities), &DxfImportOptions::default())
        .expect("bad entities skipped");
    assert_eq!(bad_res.entities.len(), 0);
    assert_eq!(bad_res.bad_objects.len(), 2);
}
