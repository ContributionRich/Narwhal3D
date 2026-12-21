// SPDX-License-Identifier: GPL-3.0-or-later
//! DXF export parity with the app (export_commands._export_dxf). `fixtures/dxf_export`:
//! `curves.3dm` (a line, a 3-D closed polyline on layer Cuts, a circle, a clockwise arc, an
//! arc out of World XY, a cubic spline, a line+arc polycurve and a box) and the bytes the app
//! wrote for all eight at tolerance 0.01 mm (rhino3dm 8.35.0, Linux x86_64).
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::dxf::CurvePart;
use narwhal_host_document::Document;
use std::path::Path;

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/dxf_export")
        .join(name)
}

#[test]
fn dxf_export_matches_the_app_byte_for_byte() {
    if !require_opennurbs() {
        return;
    }
    let doc = Document::open_3dm(&fixture("curves.3dm")).unwrap();
    let s = Scratch::new("dxf");
    let out = s.0.join("p.py.dxf");
    let ids = doc.object_ids().to_vec();
    let msg = doc.export_dxf(&ids, &out, Some(0.01)).unwrap();
    assert_eq!(
        msg.replace(&out.display().to_string(), "<path>"),
        "Exported 8 DXF entities to <path> (in millimeters, $INSUNITS 4). APPROXIMATE \
         (polyline within 0.01 millimeters): tilted, spline. NOT written (DXF export \
         writes curves only): box"
    );
    let want = std::fs::read(fixture("curves.app.dxf")).unwrap();
    let got = std::fs::read(&out).unwrap();
    assert!(got == want, "{}", String::from_utf8_lossy(&got));
}

#[test]
fn curves_classify_as_the_app_reads_them() {
    if !require_opennurbs() {
        return;
    }
    let doc = Document::open_3dm(&fixture("curves.3dm")).unwrap();
    let kinds: Vec<String> = doc
        .object_ids()
        .iter()
        .map(|&id| match doc.curve_dxf_parts(id).unwrap() {
            None => "none".into(),
            Some(parts) => parts
                .iter()
                .map(|p| match p {
                    CurvePart::Line(..) => "line",
                    CurvePart::Polyline { .. } => "polyline",
                    CurvePart::Arc { circle: true, .. } => "circle",
                    CurvePart::Arc { .. } => "arc",
                    CurvePart::Other { .. } => "other",
                })
                .collect::<Vec<_>>()
                .join("+"),
        })
        .collect();
    assert_eq!(
        kinds,
        ["line", "polyline", "circle", "arc", "other", "other", "line+arc", "none"]
    );
}

#[test]
fn nothing_exportable_is_refused_with_the_plan_message() {
    if !require_opennurbs() {
        return;
    }
    let doc = Document::open_3dm(&fixture("curves.3dm")).unwrap();
    let s = Scratch::new("dxf-none");
    let out = s.0.join("x.dxf");
    let box_id = *doc.object_ids().last().unwrap();
    let err = doc.export_dxf(&[box_id], &out, Some(0.01)).unwrap_err();
    assert_eq!(
        err.message(),
        "nothing to export -- DXF export writes curves, and no curve was selected \
         (surfaces and solids are not written to DXF yet)"
    );
    assert!(!out.exists());
}

/// Literal DXF source, not produced by either exporter. Rational cubic has
/// P=(0,0,0),(1,3,1),(4,-2,2),(6,1,3), w=(1,1/2,2,1).
fn literal_curves(unit: u32) -> String {
    format!(
        "0\nSECTION\n2\nHEADER\n9\n$INSUNITS\n70\n{unit}\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n\
0\nCIRCLE\n8\n0\n10\n3\n20\n4\n30\n0\n40\n2\n\
0\nARC\n8\n0\n10\n3\n20\n4\n30\n0\n40\n2\n50\n0\n51\n90\n\
0\nSPLINE\n8\n0\n70\n4\n71\n3\n72\n8\n73\n4\n\
40\n0\n40\n0\n40\n0\n40\n0\n40\n1\n40\n1\n40\n1\n40\n1\n\
41\n1\n41\n0.5\n41\n2\n41\n1\n\
10\n0\n20\n0\n30\n0\n10\n1\n20\n3\n30\n1\n10\n4\n20\n-2\n30\n2\n10\n6\n20\n1\n30\n3\n\
0\nENDSEC\n0\nEOF\n"
    )
}

#[test]
fn exact_dxf_roundtrip_preserves_literal_conics_rational_cubic_and_units() {
    if !require_opennurbs() {
        return;
    }
    use narwhal_host_document::display::{DisplayGeometry, NurbsCurve};
    let s = Scratch::new("exact-dxf");
    for unit in [1, 4] {
        let src = s.file("literal.dxf");
        std::fs::write(&src, literal_curves(unit)).unwrap();
        let mut doc = Document::new().unwrap();
        // Inch source remains inches on export, independently reimported as mm.
        let mut tx = doc.begin("Units");
        tx.set_units(
            if unit == 1 {
                narwhal_host_document::UNITS_INCHES
            } else {
                narwhal_host_document::UNITS_MILLIMETERS
            },
            false,
        )
        .unwrap();
        tx.commit();
        let layer = doc.current_layer();
        let mut tx = doc.begin("Import");
        let (ids, _) = tx.import_foreign(&src, layer).unwrap();
        tx.commit();
        assert_eq!(ids.len(), 3);
        let archives: Vec<_> = ids
            .iter()
            .map(|id| doc.geometry_archive(*id).unwrap())
            .collect();
        let out = s.file("exact.dxf");
        let message = doc.export_dxf_exact(&ids, &out).unwrap();
        assert!(message.contains("3 exact DXF entities"), "{message}");
        let bytes = std::fs::read_to_string(&out).unwrap();
        let expected_unit = format!("$INSUNITS\n70\n{unit}\n");
        assert!(bytes.contains(&expected_unit), "{bytes}");
        assert!(bytes.contains("\nSPLINE\n"));
        assert!(!bytes.contains("\nPOLYLINE\n") && !bytes.contains("\nLWPOLYLINE\n"));
        let mut reopened = Document::new().unwrap();
        let layer = reopened.current_layer();
        let mut tx = reopened.begin("Import");
        let (got, _) = tx.import_foreign(&out, layer).unwrap();
        tx.commit();
        assert_eq!(got.len(), 3);
        let curve = |i: usize| -> NurbsCurve {
            let DisplayGeometry::Curve(c) = reopened.display(got[i]).unwrap() else {
                panic!("not a curve")
            };
            c
        };
        let k = if unit == 1 { 25.4 } else { 1.0 };
        let circle = curve(0);
        assert_eq!(
            (circle.order, circle.cv_count(), circle.rational),
            (3, 9, true)
        );
        // Cardinal CVs lie on the independently specified exact circle.
        for i in [0, 2, 4, 6, 8] {
            let p = &circle.cvs[4 * i..4 * i + 4];
            let x = p[0] / p[3] - 3.0 * k;
            let y = p[1] / p[3] - 4.0 * k;
            assert!((x * x + y * y - 4.0 * k * k).abs() < 1e-9);
        }
        let arc = curve(1);
        assert_eq!((arc.order, arc.cv_count(), arc.rational), (3, 3, true));
        for (i, p) in [(0, [5.0, 4.0, 0.0]), (2, [3.0, 6.0, 0.0])] {
            let cv = &arc.cvs[4 * i..4 * i + 4];
            for (axis, value) in p.iter().enumerate() {
                assert!((cv[axis] / cv[3] - value * k).abs() < 1e-10);
            }
        }
        let cubic = curve(2);
        assert_eq!(
            (cubic.order, cubic.cv_count(), cubic.rational),
            (4, 4, true)
        );
        assert_eq!(cubic.knots, vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
        for j in 0..=32 {
            let t = j as f64 / 32.0;
            let u = 1.0 - t;
            let b = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
            let w = [1.0, 0.5, 2.0, 1.0];
            let p = [
                [0.0, 0.0, 0.0],
                [1.0, 3.0, 1.0],
                [4.0, -2.0, 2.0],
                [6.0, 1.0, 3.0],
            ];
            let denom: f64 = (0..4).map(|i| b[i] * w[i]).sum();
            let actual_den: f64 = (0..4).map(|i| b[i] * cubic.cvs[4 * i + 3]).sum();
            for (axis, _) in p[0].iter().enumerate() {
                let want: f64 = (0..4).map(|i| b[i] * w[i] * p[i][axis] * k).sum::<f64>() / denom;
                let actual: f64 =
                    (0..4).map(|i| b[i] * cubic.cvs[4 * i + axis]).sum::<f64>() / actual_den;
                assert!(
                    (actual - want).abs() < 1e-10,
                    "unit={unit} t={t} axis={axis}: {actual} != {want}"
                );
            }
        }
        for (&id, archive) in ids.iter().zip(archives) {
            assert_eq!(doc.geometry_archive(id).unwrap(), archive);
        }
        reopened.undo().unwrap();
        assert!(reopened.object_ids().is_empty());
        reopened.redo().unwrap();
        assert_eq!(reopened.object_ids().len(), 3);
    }
}

#[test]
fn exact_dxf_refusal_preserves_existing_destination() {
    if !require_opennurbs() {
        return;
    }
    let doc = Document::open_3dm(&fixture("curves.3dm")).unwrap();
    let s = Scratch::new("exact-refusal");
    let out = s.file("existing.dxf");
    std::fs::write(&out, b"unchanged").unwrap();
    let err = doc.export_dxf_exact(doc.object_ids(), &out).unwrap_err();
    assert!(err.message().contains("not a curve"), "{err}");
    assert_eq!(std::fs::read(&out).unwrap(), b"unchanged");
}

#[test]
fn exact_dxf_keeps_tilted_curves_and_polycurve_segments_without_approximation() {
    if !require_opennurbs() {
        return;
    }
    let doc = Document::open_3dm(&fixture("curves.3dm")).unwrap();
    let s = Scratch::new("exact-tilted");
    let out = s.file("curves.dxf");
    let ids = &doc.object_ids()[..7];
    let message = doc.export_dxf_exact(ids, &out).unwrap();
    assert!(message.contains("8 exact DXF entities"), "{message}");
    let text = std::fs::read_to_string(&out).unwrap();
    assert_eq!(
        text.matches("\nSPLINE\n").count(),
        2,
        "tilted arc and general spline"
    );
    let reopened = Document::new().unwrap();
    let imported = reopened.read_dxf(&out).unwrap();
    assert_eq!(imported.items.len(), 8);
    for i in [4, 5] {
        let narwhal_host_document::display::DisplayGeometry::Curve(c) =
            narwhal_host_document::display::decode(&imported.items[i].geometry).unwrap()
        else {
            panic!()
        };
        assert!(c.order >= 3, "never a sampled degree-1 polygon");
    }
}
