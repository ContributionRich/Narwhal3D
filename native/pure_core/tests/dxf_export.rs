//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for `narwhal_pure_core::dxf_export` (Issue #966).
//!
//! Verifies all named export schemes, versions (`R12`..`R2018`), curve styles
//! (`Natural`, `Polylines`, `Lines`), exact circle/arc/spline preservation,
//! bounded chordal approximations with measured `max_deviation <= tolerance`,
//! CAM 2-D presets, empty polycurve handling (#545), `3DFACE`/`Polyface`
//! surface modes, and round-trip loading through `narwhal_pure_core_dxf_decode`
//! and `narwhal_pure_core_dxf_reader24_decode`.

use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::dxf::{
    narwhal_pure_core_dxf_decode, narwhal_pure_core_dxf_decode_size,
    narwhal_pure_core_dxf_reader24_decode, DxfReader24Diagnostic,
};
use narwhal_pure_core::dxf_export::*;

#[derive(Debug)]
struct DecodedEntity {
    typ: i64,
    layer: String,
    color: i64,
    closed: i64,
    coords: Vec<f64>,
}

#[derive(Debug)]
struct DecodedDxf {
    insunits: i64,
    layers: Vec<(String, i64)>,
    entities: Vec<DecodedEntity>,
    skipped: Vec<(String, i64)>,
}

fn read_i64(buf: &[u8], off: &mut usize) -> i64 {
    let val = i64::from_le_bytes(buf[*off..*off + 8].try_into().unwrap());
    *off += 8;
    val
}

fn read_f64(buf: &[u8], off: &mut usize) -> f64 {
    let val = f64::from_le_bytes(buf[*off..*off + 8].try_into().unwrap());
    *off += 8;
    val
}

fn decode_with_native_reader(bytes: &[u8]) -> DecodedDxf {
    let size = unsafe { narwhal_pure_core_dxf_decode_size(bytes.as_ptr(), bytes.len()) };
    assert!(size > 0, "native DXF decode_size failed with {size}");
    let mut packed = vec![0u8; size as usize];
    let rc = unsafe {
        narwhal_pure_core_dxf_decode(
            bytes.as_ptr(),
            bytes.len(),
            packed.as_mut_ptr(),
            packed.len(),
        )
    };
    assert_eq!(rc, 0, "native DXF decode failed with {rc}");

    assert_eq!(&packed[0..4], &0x44584631u32.to_le_bytes());
    assert_eq!(&packed[4..8], &1u32.to_le_bytes());
    let mut off = 8usize;
    let insunits = read_i64(&packed, &mut off);
    let lc = read_i64(&packed, &mut off) as usize;
    let layer_lens: Vec<usize> = (0..lc)
        .map(|_| read_i64(&packed, &mut off) as usize)
        .collect();
    let mut layer_names = Vec::with_capacity(lc);
    for len in layer_lens {
        let name = String::from_utf8(packed[off..off + len].to_vec()).unwrap();
        off += len;
        layer_names.push(name);
    }
    let layer_colors: Vec<i64> = (0..lc).map(|_| read_i64(&packed, &mut off)).collect();
    let layers = layer_names.into_iter().zip(layer_colors).collect();

    let ec = read_i64(&packed, &mut off) as usize;
    let types: Vec<i64> = (0..ec).map(|_| read_i64(&packed, &mut off)).collect();
    let ent_layer_lens: Vec<usize> = (0..ec)
        .map(|_| read_i64(&packed, &mut off) as usize)
        .collect();
    let mut ent_layers = Vec::with_capacity(ec);
    for len in ent_layer_lens {
        let name = String::from_utf8(packed[off..off + len].to_vec()).unwrap();
        off += len;
        ent_layers.push(name);
    }
    let ent_colors: Vec<i64> = (0..ec).map(|_| read_i64(&packed, &mut off)).collect();
    let ent_closed: Vec<i64> = (0..ec).map(|_| read_i64(&packed, &mut off)).collect();
    let coord_counts: Vec<usize> = (0..ec)
        .map(|_| read_i64(&packed, &mut off) as usize)
        .collect();

    let mut entities = Vec::with_capacity(ec);
    for i in 0..ec {
        let coords = (0..coord_counts[i])
            .map(|_| read_f64(&packed, &mut off))
            .collect();
        entities.push(DecodedEntity {
            typ: types[i],
            layer: ent_layers[i].clone(),
            color: ent_colors[i],
            closed: ent_closed[i],
            coords,
        });
    }

    let sk = read_i64(&packed, &mut off) as usize;
    let sk_lens: Vec<usize> = (0..sk)
        .map(|_| read_i64(&packed, &mut off) as usize)
        .collect();
    let mut sk_names = Vec::with_capacity(sk);
    for len in sk_lens {
        let name = String::from_utf8(packed[off..off + len].to_vec()).unwrap();
        off += len;
        sk_names.push(name);
    }
    let sk_counts: Vec<i64> = (0..sk).map(|_| read_i64(&packed, &mut off)).collect();
    let skipped = sk_names.into_iter().zip(sk_counts).collect();

    DecodedDxf {
        insunits,
        layers,
        entities,
        skipped,
    }
}

fn check_reader24_loads(bytes: &[u8]) {
    let mut diag = DxfReader24Diagnostic::default();
    let mut written = 0usize;
    let mut buf = vec![0u8; 64 * 1024];
    let rc = unsafe {
        narwhal_pure_core_dxf_reader24_decode(
            bytes.as_ptr(),
            bytes.len(),
            4300,
            buf.as_mut_ptr(),
            buf.len(),
            &mut written,
            &mut diag,
        )
    };
    assert_eq!(
        rc, 0,
        "reader24 decode failed: code={} detail={}",
        diag.code, diag.detail
    );
    assert!(written > 8);
}

#[test]
fn circle_exported_natural_writes_exact_circle_entity_and_loads_in_r12_reader() {
    let input = DxfExportInput {
        layers: vec![DxfLayer {
            name: "Cut".to_string(),
            color: LayerColor::Rgb([255, 0, 0]),
        }],
        objects: vec![DxfExportObject {
            layer: "Cut".to_string(),
            color: None,
            geometry: DxfGeometry::Curve(DxfCurve::circle_xy([12.5, -4.0, 2.0], 7.25)),
        }],
        scheme: SchemeOptions {
            unit: ExportUnit::Millimeters,
            ..ExportScheme::R12Natural.options()
        },
    };

    let report = export_dxf(&input).expect("Natural R12 export must succeed");
    assert_eq!(report.version, DxfVersion::R12);
    assert_eq!(report.exact_entity_count, 1);
    assert_eq!(report.approximated_count, 0);
    assert_eq!(report.max_deviation, 0.0);
    assert!(report.approximations.is_empty());

    let text = std::str::from_utf8(&report.dxf_bytes).unwrap();
    assert!(text.contains("9\n$ACADVER\n1\nAC1009\n"));
    assert!(text.contains("9\n$INSUNITS\n70\n4\n"));
    assert!(text.contains("0\nCIRCLE\n"));

    let decoded = decode_with_native_reader(&report.dxf_bytes);
    assert_eq!(decoded.insunits, 4);
    assert_eq!(decoded.layers, vec![("Cut".to_string(), 1)]);
    assert_eq!(decoded.entities.len(), 1);
    // DT_CIRCLE = 1
    assert_eq!(decoded.entities[0].typ, 1);
    assert_eq!(decoded.entities[0].layer, "Cut");
    assert_eq!(decoded.entities[0].color, 1);
    assert_eq!(decoded.entities[0].coords, vec![12.5, -4.0, 2.0, 7.25]);
    assert!(decoded.skipped.is_empty());
    check_reader24_loads(&report.dxf_bytes);
}

#[test]
fn circle_and_spline_exported_lines_stay_within_tolerance_with_reported_deviation() {
    let spline = DxfSpline::from_cubic_bezier_chain(
        vec![
            [0.0, 0.0, 0.0],
            [2.0, 6.0, 0.0],
            [6.0, -6.0, 0.0],
            [8.0, 0.0, 0.0],
        ],
        false,
    )
    .unwrap();
    let tol = 0.005;
    let input = DxfExportInput {
        layers: vec![DxfLayer {
            name: "Paths".to_string(),
            color: LayerColor::Aci(3),
        }],
        objects: vec![
            DxfExportObject {
                layer: "Paths".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::circle_xy([0.0, 0.0, 0.0], 10.0)),
            },
            DxfExportObject {
                layer: "Paths".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::Spline(spline)),
            },
        ],
        scheme: SchemeOptions {
            tolerance: tol,
            ..ExportScheme::R12Lines.options()
        },
    };

    let report = export_dxf(&input).expect("Lines export must succeed");
    assert_eq!(report.approximated_count, 2);
    assert!(report.max_deviation > 0.0);
    assert!(
        report.max_deviation <= tol,
        "max_deviation {} exceeded tolerance {}",
        report.max_deviation,
        tol
    );
    assert_eq!(report.approximations.len(), 2);
    for rec in &report.approximations {
        assert_eq!(rec.target_kind, "LINE");
        assert!(rec.max_deviation >= 0.0 && rec.max_deviation <= tol);
        assert!(rec.segment_count >= 4);
    }

    let decoded = decode_with_native_reader(&report.dxf_bytes);
    assert_eq!(decoded.entities.len(), report.entity_count);
    // Every emitted entity under Lines must be DT_LINE (0).
    assert!(decoded.entities.iter().all(|e| e.typ == 0));
    // Verify circle vertices lie on radius 10.0 within floating-point format precision.
    let circle_segs = report.approximations[0].segment_count;
    for ent in &decoded.entities[..circle_segs] {
        let r0 = (ent.coords[0].dpowi(2) + ent.coords[1].dpowi(2)).sqrt();
        let r1 = (ent.coords[3].dpowi(2) + ent.coords[4].dpowi(2)).sqrt();
        assert!((r0 - 10.0).abs() < 1e-6);
        assert!((r1 - 10.0).abs() < 1e-6);
    }
}

#[test]
fn spline_kept_in_r2007_to_r2018_natural_and_approximated_in_r12_natural() {
    let spline = DxfSpline::from_cubic_bezier_chain(
        vec![
            [0.0, 0.0, 0.0],
            [1.0, 3.0, 0.0],
            [3.0, 3.0, 0.0],
            [4.0, 0.0, 0.0],
        ],
        false,
    )
    .unwrap();
    let make_input = |scheme: ExportScheme| DxfExportInput {
        layers: vec![],
        objects: vec![DxfExportObject {
            layer: "0".to_string(),
            color: None,
            geometry: DxfGeometry::Curve(DxfCurve::Spline(spline.clone())),
        }],
        scheme: scheme.options(),
    };

    for (scheme, acad) in [
        (ExportScheme::R2007Natural, "AC1021"),
        (ExportScheme::R2010Natural, "AC1024"),
        (ExportScheme::R2013Natural, "AC1027"),
        (ExportScheme::R2018Natural, "AC1032"),
    ] {
        let report = export_dxf(&make_input(scheme)).unwrap();
        let text = std::str::from_utf8(&report.dxf_bytes).unwrap();
        assert!(text.contains(acad), "missing {acad}");
        assert!(text.contains("0\nSPLINE\n"), "missing SPLINE for {acad}");
        assert!(
            text.contains("100\nAcDbEntity\n") && text.contains("100\nAcDbSpline\n"),
            "missing modern subclass markers for {acad}"
        );
        assert_eq!(report.exact_entity_count, 1);
        assert_eq!(report.approximated_count, 0);
        assert_eq!(report.max_deviation, 0.0);

        let decoded = decode_with_native_reader(&report.dxf_bytes);
        assert_eq!(decoded.entities.len(), 1);
        assert_eq!(decoded.entities[0].typ, 5); // DT_SPLINE
        check_reader24_loads(&report.dxf_bytes);
    }

    let r12 = export_dxf(&make_input(ExportScheme::R12Natural)).unwrap();
    let text = std::str::from_utf8(&r12.dxf_bytes).unwrap();
    assert!(text.contains("AC1009"));
    assert!(!text.contains("0\nSPLINE\n"));
    assert!(text.contains("0\nPOLYLINE\n"));
    assert_eq!(r12.approximated_count, 1);
    assert!(r12.max_deviation > 0.0 && r12.max_deviation <= DEFAULT_TOLERANCE);
    let decoded = decode_with_native_reader(&r12.dxf_bytes);
    assert_eq!(decoded.entities[0].typ, 3); // DT_POLYLINE
    assert_eq!(decoded.entities[0].closed, 0);
}

#[test]
fn polylines_scheme_and_arcs_and_polyface_behave_as_configured() {
    let tol = 0.002;
    let circle_poly = export_dxf(&DxfExportInput {
        layers: vec![DxfLayer {
            name: "Curves".to_string(),
            color: LayerColor::Aci(2),
        }],
        objects: vec![
            DxfExportObject {
                layer: "Curves".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::circle_xy([0.0, 0.0, 0.0], 5.0)),
            },
            DxfExportObject {
                layer: "Curves".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::Arc {
                    center: [10.0, 0.0, 0.0],
                    normal: [0.0, 0.0, -1.0],
                    radius: 4.0,
                    start_deg: 0.0,
                    end_deg: 90.0,
                }),
            },
        ],
        scheme: SchemeOptions {
            tolerance: tol,
            unit: ExportUnit::Meters,
            ..ExportScheme::R12Polylines.options()
        },
    })
    .unwrap();

    assert_eq!(circle_poly.insunits, 6);
    assert_eq!(circle_poly.approximated_count, 2);
    assert!(circle_poly.max_deviation > 0.0 && circle_poly.max_deviation <= tol);
    let decoded = decode_with_native_reader(&circle_poly.dxf_bytes);
    assert_eq!(decoded.insunits, 6);
    assert_eq!(decoded.entities.len(), 2);
    assert_eq!(decoded.entities[0].typ, 3);
    assert_eq!(decoded.entities[0].closed, 1);
    assert_eq!(decoded.entities[1].typ, 3);
    assert_eq!(decoded.entities[1].closed, 0);

    // Tilted arc in Natural mode approximates cleanly without dropping geometry;
    // horizontal clockwise arc swaps start/end angles cleanly.
    let natural_arcs = export_dxf(&DxfExportInput {
        layers: vec![],
        objects: vec![
            DxfExportObject {
                layer: "0".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::Arc {
                    center: [0.0, 0.0, 0.0],
                    normal: [0.0, 0.0, -1.0],
                    radius: 3.0,
                    start_deg: 10.0,
                    end_deg: 80.0,
                }),
            },
            DxfExportObject {
                layer: "0".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(DxfCurve::Arc {
                    center: [0.0, 0.0, 0.0],
                    normal: [0.0, 1.0, 1.0],
                    radius: 3.0,
                    start_deg: 0.0,
                    end_deg: 90.0,
                }),
            },
        ],
        scheme: ExportScheme::R12Natural.options(),
    })
    .unwrap();
    assert_eq!(natural_arcs.exact_entity_count, 1);
    assert_eq!(natural_arcs.approximated_count, 1);
    assert!(natural_arcs.max_deviation <= DEFAULT_TOLERANCE);
    let decoded_arcs = decode_with_native_reader(&natural_arcs.dxf_bytes);
    assert_eq!(decoded_arcs.entities[0].typ, 2); // DT_ARC
    assert_eq!(decoded_arcs.entities[0].coords[4..6], [80.0, 10.0]);
    assert_eq!(decoded_arcs.entities[1].typ, 3); // DT_POLYLINE

    // Polyface surface mode emits a polyface polyline.
    // Note: native DXF readers in `dxf.rs` only reconstruct curve entities, so
    // Polyface is an export-only surface mode verified via its DXF records/flags.
    let polyface = export_dxf(&DxfExportInput {
        layers: vec![],
        objects: vec![DxfExportObject {
            layer: "0".to_string(),
            color: None,
            geometry: DxfGeometry::SurfaceMesh(DxfMesh {
                vertices: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                faces: vec![vec![0, 1, 2]],
            }),
        }],
        scheme: SchemeOptions {
            surface_style: SurfaceStyle::Polyface,
            ..ExportScheme::R12Natural.options()
        },
    })
    .unwrap();
    assert_eq!(polyface.mesh_entity_count, 1);
    let text = std::str::from_utf8(&polyface.dxf_bytes).unwrap();
    assert!(text.contains("70\n64\n"));
    assert!(text.contains("70\n192\n"));
    assert!(text.contains("70\n128\n"));
}

#[test]
fn nonplanar_polyline_flags_large_coords_microinches_and_ngon_rejection() {
    // Nonplanar 3D line in Polylines mode emits bit 8 on POLYLINE and bit 32 on VERTEX.
    let poly_3d = export_dxf(&DxfExportInput {
        layers: vec![],
        objects: vec![DxfExportObject {
            layer: "0".to_string(),
            color: None,
            geometry: DxfGeometry::Curve(DxfCurve::Line {
                start: [1_000_000_000.0, 0.0, 1.0],
                end: [1_000_000_001.0, 0.0, 2.0],
            }),
        }],
        scheme: SchemeOptions {
            unit: ExportUnit::Microinches,
            ..ExportScheme::R12Polylines.options()
        },
    })
    .unwrap();
    assert_eq!(poly_3d.insunits, 8);
    let text = std::str::from_utf8(&poly_3d.dxf_bytes).unwrap();
    assert!(text.contains("70\n8\n"), "missing 3D POLYLINE bit 8");
    assert!(text.contains("70\n32\n"), "missing 3D VERTEX bit 32");
    assert!(text.contains("1000000000\n") && text.contains("1000000001\n"));

    let decoded = decode_with_native_reader(&poly_3d.dxf_bytes);
    assert_eq!(decoded.insunits, 8);
    assert_eq!(
        decoded.entities[0].coords,
        vec![1_000_000_000.0, 0.0, 1.0, 1_000_000_001.0, 0.0, 2.0]
    );

    // Concave / >4-vertex n-gon is explicitly refused instead of corrupting boundaries.
    let ngon = export_dxf(&DxfExportInput {
        layers: vec![],
        objects: vec![DxfExportObject {
            layer: "0".to_string(),
            color: None,
            geometry: DxfGeometry::SurfaceMesh(DxfMesh {
                vertices: vec![
                    [0.0, 0.0, 0.0],
                    [3.0, 0.0, 0.0],
                    [3.0, 3.0, 0.0],
                    [2.0, 1.0, 0.0],
                    [0.0, 3.0, 0.0],
                ],
                faces: vec![vec![0, 1, 2, 3, 4]],
            }),
        }],
        scheme: ExportScheme::R12Natural.options(),
    });
    assert!(matches!(ngon, Err(ExportError::InvalidMesh(_))));
}

#[test]
fn cam_presets_filter_non_curves_project_to_z_zero_and_write_units() {
    let mesh = DxfMesh {
        vertices: vec![[0.0, 0.0, 5.0], [10.0, 0.0, 5.0], [0.0, 10.0, 5.0]],
        faces: vec![vec![0, 1, 2]],
    };
    let line = DxfCurve::Line {
        start: [1.0, 2.0, 15.0],
        end: [4.0, 6.0, -3.5],
    };
    let circle = DxfCurve::circle_xy([5.0, 5.0, 9.0], 2.5);

    let input = DxfExportInput {
        layers: vec![DxfLayer {
            name: "Profile".to_string(),
            color: LayerColor::Aci(5),
        }],
        objects: vec![
            DxfExportObject {
                layer: "Profile".to_string(),
                color: None,
                geometry: DxfGeometry::SurfaceMesh(mesh),
            },
            DxfExportObject {
                layer: "Profile".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(line),
            },
            DxfExportObject {
                layer: "Profile".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(circle),
            },
        ],
        scheme: ExportScheme::CamImperial.options(),
    };

    let report = export_dxf(&input).expect("CAM Imperial export must succeed");
    assert_eq!(report.insunits, 1); // Inches
    assert_eq!(report.skipped_non_curves, 1);
    assert_eq!(report.mesh_entity_count, 0);
    assert_eq!(report.entity_count, 2);

    let decoded = decode_with_native_reader(&report.dxf_bytes);
    assert_eq!(decoded.insunits, 1);
    assert_eq!(decoded.entities.len(), 2);
    assert_eq!(
        decoded.entities[0].coords,
        vec![1.0, 2.0, 0.0, 4.0, 6.0, 0.0]
    );
    assert_eq!(decoded.entities[1].coords, vec![5.0, 5.0, 0.0, 2.5]);

    let metric = export_dxf(&DxfExportInput {
        scheme: ExportScheme::CamMetric.options(),
        ..input
    })
    .unwrap();
    assert_eq!(metric.insunits, 4);
    assert_eq!(metric.skipped_non_curves, 1);
}

#[test]
fn empty_polycurve_is_skipped_cleanly_and_surface_3dface_works_when_enabled() {
    let empty_poly = DxfCurve::PolyCurve { segments: vec![] };
    let nested_empty = DxfCurve::PolyCurve {
        segments: vec![
            DxfCurve::PolyCurve { segments: vec![] },
            DxfCurve::Polyline {
                points: vec![[0.0, 0.0, 0.0]],
                closed: false,
            },
        ],
    };
    let mesh = DxfMesh {
        vertices: vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ],
        faces: vec![vec![0, 1, 2, 3]],
    };

    let input = DxfExportInput {
        layers: vec![],
        objects: vec![
            DxfExportObject {
                layer: "Empty".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(empty_poly),
            },
            DxfExportObject {
                layer: "Empty".to_string(),
                color: None,
                geometry: DxfGeometry::Curve(nested_empty),
            },
            DxfExportObject {
                layer: "Faces".to_string(),
                color: None,
                geometry: DxfGeometry::SurfaceMesh(mesh),
            },
        ],
        scheme: ExportScheme::R12Natural.options(),
    };

    let report = export_dxf(&input).expect("empty polycurve must not error");
    assert_eq!(report.skipped_empty, 3);
    assert_eq!(report.mesh_entity_count, 1);
    assert_eq!(report.entity_count, 1);
    let text = std::str::from_utf8(&report.dxf_bytes).unwrap();
    assert!(text.contains("0\n3DFACE\n"));

    let decoded = decode_with_native_reader(&report.dxf_bytes);
    assert_eq!(decoded.skipped, vec![("3DFACE".to_string(), 1)]);
}
